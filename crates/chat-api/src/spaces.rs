//! Spaces: making them, inviting people in, roles, categories, and each
//! person's own arrangement of them.

use chat_model::{Category, Id, Invite, InvitePreview, PermissionSet, Role};
use chat_model::perms::Permission;
use server::server;
use server_kit::Auth;

use crate::{Answer, Principal};

#[cfg(feature = "server")]
mod body {
    use chat_model::perms::{self, Permission};
    use chat_model::{Id, Role, Space};

    use crate::srv::{app, db, fail, forbidden, me, space_topic};
    use chat_model::live::Event;
    use crate::{ApiError, Failure, Principal};

    /// Restate the space's whole role set to everyone in it, so new names and
    /// permissions land on every connection.
    pub async fn publish_roles(space: Id) {
        let roles = app().db.space(space).await.map(|s| s.roles.values().into_iter().cloned().collect::<Vec<Role>>()).unwrap_or_default();
        app().bus.publish(vec![space_topic(space)], Event::RolesChanged { space, roles }).await;
    }

    /// The space and the caller's effective permissions in it; refused unless
    /// they are in it.
    pub async fn member(p: &Principal, space: Id) -> Result<(Id, Space), Failure> {
        let account = me(p).await?;
        let s = app().db.space(space).await.map_err(db)?;
        perms::effective(&s, account.id()).ok_or_else(|| fail(ApiError::NotFound))?;
        Ok((account.id(), s))
    }

    /// As [`member`], and they may manage the space's own settings.
    pub async fn manager(p: &Principal, space: Id) -> Result<(Id, Space), Failure> {
        let (me, s) = member(p, space).await?;
        if !perms::can(&s, me, Permission::ManageSpaceSettings) {
            return Err(forbidden("Only those who manage space settings can change that."));
        }
        Ok((me, s))
    }
}

/// Make a space with a text and a voice channel to start. Returns its id.
#[server(tags(limit = "10/min"))]
pub async fn create_space(name: String, user: Auth<Principal>) -> Answer<Id> {
    use chat_db::NewSpace;

    use crate::srv::{app, db, invalid, me, resync};
    let account = me(&user.0).await?;
    let name = chat_model::text::name(&name).map_err(invalid("name"))?;
    let (space, _) = app().db.create_space(&NewSpace { name, owner: account.id() }).await.map_err(db)?;
    resync(&[account.id()]).await;
    Ok(space.id)
}

/// Rename a space, or change its icon (an upload id from `files`, or
/// `None` to remove it).
#[server]
pub async fn rename_space(space: Id, name: String, user: Auth<Principal>) -> Answer<()> {
    use chat_model::live::Event;

    use crate::srv::{app, db, invalid, space_topic};
    let (_, s) = body::manager(&user.0, space).await?;
    let name = chat_model::text::name(&name).map_err(invalid("name"))?;
    app().db.rename_space(space, &name, s.icon.as_deref()).await.map_err(db)?;
    app()
        .bus
        .publish(vec![space_topic(space)], Event::SpaceRenamed { space, name, icon: s.icon })
        .await;
    Ok(())
}

/// Delete a space and everything in it. Owner only.
#[server]
pub async fn delete_space(space: Id, user: Auth<Principal>) -> Answer<()> {
    use chat_model::live::Event;

    use crate::srv::{app, db, forbidden, space_topic};
    let (me, s) = body::member(&user.0, space).await?;
    if me != s.owner {
        return Err(forbidden("Only the owner can delete a space."));
    }
    let members = app().db.member_ids(space).await.map_err(db)?;
    app().db.delete_space(space).await.map_err(db)?;
    app().bus.publish(vec![space_topic(space)], Event::SpaceRemoved { space }).await;
    crate::srv::resync(&members).await;
    Ok(())
}

/// Leave a space. The owner transfers it first.
#[server]
pub async fn leave_space(space: Id, user: Auth<Principal>) -> Answer<()> {
    use chat_model::live::Event;

    use crate::srv::{app, db, resync, space_topic};
    let (me, _) = body::member(&user.0, space).await?;
    app().db.remove_member(space, me).await.map_err(db)?;
    // A call in one of its channels goes with it.
    if let Ok(Some((_, channel, _))) = app().db.my_room(me).await {
        if app().db.channel(channel).await.is_ok_and(|c| c.space == Some(space)) {
            crate::calls::leave_everywhere(me).await;
        }
    }
    app().bus.publish(vec![space_topic(space)], Event::MemberLeft { space, user: me }).await;
    app().bus.to_user(me, Event::SpaceRemoved { space }).await;
    resync(&[me]).await;
    Ok(())
}

/// Remove someone from a space.
#[server]
pub async fn remove_member(space: Id, member: Id, user: Auth<Principal>) -> Answer<()> {
    use chat_model::live::Event;
    use chat_model::perms;

    use crate::srv::{app, db, forbidden, resync, space_topic};
    let (me, s) = body::member(&user.0, space).await?;
    if !perms::can_moderate(&s, me, member) {
        return Err(forbidden("You can't remove them."));
    }
    app().db.remove_member(space, member).await.map_err(db)?;
    app().bus.publish(vec![space_topic(space)], Event::MemberLeft { space, user: member }).await;
    app().bus.to_user(member, Event::SpaceRemoved { space }).await;
    resync(&[member]).await;
    Ok(())
}

/// Ban someone: they leave now, and a ban holds the seat closed until unban.
#[server]
pub async fn ban_member(space: Id, member: Id, user: Auth<Principal>) -> Answer<()> {
    use chat_model::live::Event;
    use chat_model::perms;

    use crate::srv::{app, db, forbidden, resync, space_topic};
    let (me, s) = body::member(&user.0, space).await?;
    if !perms::can_ban(&s, me, member) {
        return Err(forbidden("You can't ban them."));
    }
    app().db.ban(space, member).await.map_err(db)?;
    app().bus.publish(vec![space_topic(space)], Event::MemberLeft { space, user: member }).await;
    app().bus.to_user(member, Event::SpaceRemoved { space }).await;
    resync(&[member]).await;
    Ok(())
}

/// Lift a ban. They come back the way anyone does: through an invite.
#[server]
pub async fn unban_member(space: Id, member: Id, user: Auth<Principal>) -> Answer<()> {
    use chat_model::perms;

    use crate::srv::{app, db, forbidden};
    let (me, s) = body::member(&user.0, space).await?;
    // The banned person is out of the space, so rank cannot be compared
    // against their seat; the permission bit is what buys the lift.
    if !perms::can(&s, me, Permission::BanMembers) {
        return Err(forbidden("You can't unban them."));
    }
    app().db.unban(space, member).await.map_err(db)?;
    Ok(())
}

/// Time someone out for `minutes`, or clear their timeout with `None`. A
/// timed-out member cannot send or speak until it expires.
#[server]
pub async fn timeout_member(space: Id, member: Id, minutes: Option<u32>, user: Auth<Principal>) -> Answer<()> {
    use chat_model::perms;

    use crate::srv::{app, db, forbidden};
    let (me, s) = body::member(&user.0, space).await?;
    if !perms::can_timeout(&s, me, member) {
        return Err(forbidden("You can't time them out."));
    }
    app().db.set_timeout(space, member, minutes).await.map_err(db)?;
    Ok(())
}

/// Set the roles someone holds. The caller moderates the target and manages
/// roles — clearing a member's roles is an act too — and no role handed out
/// carries power the caller does not hold.
#[server]
pub async fn set_roles(space: Id, member: Id, roles: Vec<Id>, user: Auth<Principal>) -> Answer<()> {
    use chat_model::live::Event;
    use chat_model::perms;

    use crate::srv::{app, db, forbidden, resync, space_topic};
    let (me, s) = body::member(&user.0, space).await?;
    if !perms::can_set_roles(&s, me, member, &roles) {
        return Err(forbidden("You can't give those roles."));
    }
    app().db.set_role_ids(space, member, &roles).await.map_err(db)?;
    app().bus.publish(vec![space_topic(space)], Event::MemberRoles { space, user: member, roles }).await;
    // What they hear in the space changes with their roles.
    resync(&[member]).await;
    Ok(())
}

/// Set the space's everyone baseline: what every member holds whatever
/// their roles say. [`Permission::ManageRoles`] buys the act (the owner
/// always may), the new baseline may carry only powers the caller holds,
/// and the admin tag is never allowed in a baseline.
#[server]
pub async fn set_everyone(space: Id, permissions: PermissionSet, user: Auth<Principal>) -> Answer<()> {
    use chat_model::live::Event;
    use chat_model::perms;

    use crate::srv::{app, db, forbidden, resync, space_topic};
    let (me, s) = body::member(&user.0, space).await?;
    if !perms::can_set_everyone(&s, me, permissions) {
        return Err(forbidden("You can't set a baseline beyond the powers you have."));
    }
    app().db.set_everyone(space, permissions).await.map_err(db)?;
    // Restate the space's baseline, so every connection re-derives what they may see.
    app().bus
        .publish(
            vec![space_topic(space)],
            Event::BaselineChanged { space, everyone: permissions },
        )
        .await;
    // Who may see a gated channel changes with the baseline: everyone re-derives
    // their subscriptions.
    resync(&app().db.member_ids(space).await.unwrap_or_default()).await;
    Ok(())
}

/// The roles a space hands out, in list order.
#[server]
pub async fn space_roles(space: Id, user: Auth<Principal>) -> Answer<Vec<Role>> {
    let (_, s) = body::member(&user.0, space).await?;
    let mut roles = s.roles.values().into_iter().map(|r| r.clone()).collect::<Vec<Role>>();
    roles.sort_by_key(|r| (r.position, r.id));
    Ok(roles)
}

/// Create a role with a name, a permission set, an optional display
/// colour (0xRRGGBB; `None` draws the plain role colour) and whether
/// `@RoleName` pings its holders.
#[server]
pub async fn create_role(space: Id, name: String, permissions: PermissionSet, colour: Option<u32>, mentionable: bool, user: Auth<Principal>) -> Answer<Role> {
    use chat_model::perms;

    use crate::srv::{app, db, forbidden, invalid};
    let (me, s) = body::member(&user.0, space).await?;
    if !perms::can_author_role(&s, me, permissions) {
        return Err(forbidden("You can't create a role with powers you do not have."));
    }
    if !perms::valid_colour(colour) {
        return Err(invalid("colour")("A role colour must be 0xRRGGBB.".into()));
    }
    let name = chat_model::text::name(&name).map_err(invalid("name"))?;
    let role = app().db.create_role(space, &name, permissions, colour, mentionable).await.map_err(db)?;
    body::publish_roles(space).await;
    Ok(role)
}

/// Rename a role, change what it allows, or restate its display colour
/// (0xRRGGBB; `None` clears it), in place. The colour is set to exactly what
/// is sent, like the name.
#[server]
pub async fn update_role(space: Id, role: Id, name: String, permissions: PermissionSet, colour: Option<u32>, mentionable: bool, user: Auth<Principal>) -> Answer<()> {
    use chat_model::perms;

    use crate::srv::{app, db, forbidden, invalid};
    let (me, s) = body::member(&user.0, space).await?;
    if !s.roles.contains_key(&role) {
        return Err(forbidden("That role doesn't exist."));
    }
    // Hierarchy: a member may rewrite only roles at or below their own top
    // role; the owner is exempt.
    if !perms::can_edit_role(&s, me, role) {
        return Err(forbidden("You can't edit a role above your own."));
    }
    if !perms::can_author_role(&s, me, permissions) {
        return Err(forbidden("You can't grant powers you do not have."));
    }
    if !perms::valid_colour(colour) {
        return Err(invalid("colour")("A role colour must be 0xRRGGBB.".into()));
    }
    let name = chat_model::text::name(&name).map_err(invalid("name"))?;
    app().db.update_role(space, role, &name, permissions, colour, mentionable).await.map_err(db)?;
    body::publish_roles(space).await;
    // A role's powers moved, so who can see a gated channel may change:
    // everyone in the space must re-derive their subscriptions.
    crate::srv::resync(&app().db.member_ids(space).await.unwrap_or_default()).await;
    Ok(())
}

/// Move a role to `position` on the ladder (lower is more senior). A swap is
/// two calls, since two roles may share a position.
#[server]
pub async fn move_role(space: Id, role: Id, position: i32, user: Auth<Principal>) -> Answer<()> {
    use chat_model::perms;

    use crate::srv::{app, db, forbidden};
    let (me, s) = body::member(&user.0, space).await?;
    if !s.roles.contains_key(&role) {
        return Err(forbidden("That role doesn't exist."));
    }
    if !perms::can_edit_role(&s, me, role) {
        return Err(forbidden("You can't move a role above your own."));
    }
    if !perms::reaches_role(&s, me, position) {
        return Err(forbidden("You can't move a role to or above your own rank."));
    }
    app().db.set_role_position(space, role, position).await.map_err(db)?;
    body::publish_roles(space).await;
    Ok(())
}

/// Delete a role; everyone holding it drops it.
#[server]
pub async fn delete_role(space: Id, role: Id, user: Auth<Principal>) -> Answer<()> {
    use chat_model::perms;

    use crate::srv::{app, db, forbidden};
    let (me, s) = body::member(&user.0, space).await?;
    // Hierarchy: a member may delete only roles at or below their own top
    // role; the owner is exempt.
    if !perms::can_edit_role(&s, me, role) {
        return Err(forbidden("You can't delete a role above your own."));
    }
    app().db.delete_role(space, role).await.map_err(db)?;
    body::publish_roles(space).await;
    // The role is gone for everyone holding it, so who may see a gated
    // channel changes again: everyone re-derives their subscriptions.
    crate::srv::resync(&app().db.member_ids(space).await.unwrap_or_default()).await;
    Ok(())
}

/// Hand the space to another member; the owner becomes an admin.
#[server]
pub async fn transfer_space(space: Id, to: Id, user: Auth<Principal>) -> Answer<()> {
    use chat_model::live::Event;

    use crate::srv::{app, db, forbidden, resync, space_topic};
    let (me, s) = body::member(&user.0, space).await?;
    if me != s.owner {
        return Err(forbidden("Only the owner can transfer a space."));
    }
    app().db.transfer_space(space, me, to).await.map_err(db)?;
    app().bus.publish(vec![space_topic(space)], Event::OwnerChanged { space, owner: to }).await;
    resync(&[me, to]).await;
    Ok(())
}

/// Make an invite. Managing invites is what buys it: a plain member cannot
/// hand out ways into a space.
#[server(tags(limit = "10/min"))]
pub async fn create_invite(space: Id, max_uses: Option<u32>, hours: Option<u32>, user: Auth<Principal>) -> Answer<Invite> {
    use crate::srv::{app, db, forbidden};
    let (me, s) = body::member(&user.0, space).await?;
    if !chat_model::perms::can(&s, me, chat_model::perms::Permission::ManageInvites) {
        return Err(forbidden("Only those who manage invites can make one."));
    }
    let expires = hours.map(|h| time::OffsetDateTime::now_utc() + time::Duration::hours(h.clamp(1, 24 * 30) as i64));
    app().db.create_invite(space, me, max_uses.map(|m| m.clamp(1, 1000)), expires).await.map_err(db)
}

/// A space's invites that still work.
#[server]
pub async fn invites(space: Id, user: Auth<Principal>) -> Answer<Vec<Invite>> {
    use chat_model::perms;
    use crate::srv::{app, db, forbidden};
    let (me, s) = body::member(&user.0, space).await?;
    if !perms::can(&s, me, Permission::ManageInvites) {
        return Err(forbidden("Only those who manage invites can see them."));
    }
    app().db.invites(space).await.map_err(db)
}

#[server]
pub async fn revoke_invite(space: Id, code: String, user: Auth<Principal>) -> Answer<()> {
    use chat_model::perms;
    use crate::srv::{app, db, forbidden};
    let (me, s) = body::member(&user.0, space).await?;
    if !perms::can(&s, me, Permission::ManageInvites) {
        return Err(forbidden("Only those who manage invites can revoke one."));
    }
    app().db.revoke_invite(space, &code).await.map_err(db)
}

/// What an invite leads to.
#[server(tags(limit = "30/min"))]
pub async fn invite_preview(code: String, user: Auth<Principal>) -> Answer<InvitePreview> {
    use crate::srv::{app, db, me};
    let account = me(&user.0).await?;
    app().db.invite_preview(code.trim(), Some(account.id())).await.map_err(db)
}

/// Join a space by invite. Returns its id.
#[server(tags(limit = "20/min"))]
pub async fn join_space(code: String, user: Auth<Principal>) -> Answer<Id> {
    use chat_db::{InviteOutcome, NewMessage};
    use chat_model::live::Event;
    use chat_model::{ChannelKind, MessageKind};

    use crate::srv::{app, db, me, resync, space_topic};
    let account = me(&user.0).await?;
    let a = app();
    let code = code.trim().rsplit('/').next().unwrap_or("").to_string();
    match a.db.redeem_invite(&code, account.id()).await.map_err(db)? {
        InviteOutcome::AlreadyMember { space } => Ok(space),
        InviteOutcome::Joined { space, member } => {
            a.bus
                .publish(
                    vec![space_topic(space)],
                    Event::MemberJoined { space, user: account.me.user.clone(), member },
                )
                .await;
            // Say so in the space's first text channel everyone can see.
            let channels = a.db.space_channels(space).await.map_err(db)?;
            let mut open: Vec<_> =
                channels.iter().filter(|c| c.kind == ChannelKind::Text && c.view == 0).collect();
            open.sort_by_key(|c| (c.category.is_some(), c.position));
            if let Some(c) = open.first() {
                if let Ok(posted) = a
                    .db
                    .post(&NewMessage {
                        channel: c.id,
                        author: account.id(),
                        kind: MessageKind::Joined,
                        body: String::new(),
                        reply_to: None,
                        mentions: vec![],
                        everyone: false,
                        mention_roles: vec![],
                        attachments: vec![],
                    })
                    .await
                {
                    a.bus
                        .publish(vec![space_topic(space)], Event::MessageCreated { message: posted.message })
                        .await;
                }
            }
            resync(&[account.id()]).await;
            crate::srv::announce_presence(account.id()).await;
            Ok(space)
        }
    }
}

#[server]
pub async fn create_category(space: Id, name: String, user: Auth<Principal>) -> Answer<Category> {
    use chat_model::live::Event;

    use crate::srv::{app, db, invalid, space_topic};
    body::manager(&user.0, space).await?;
    let name = chat_model::text::name(&name).map_err(invalid("name"))?;
    let cat = app().db.create_category(space, &name).await.map_err(db)?;
    let categories = app().db.space(space).await.map_err(db)?.categories;
    app().bus.publish(vec![space_topic(space)], Event::CategoriesChanged { space, categories }).await;
    Ok(cat)
}

#[server]
pub async fn rename_category(space: Id, category: Id, name: String, user: Auth<Principal>) -> Answer<()> {
    use chat_model::live::Event;

    use crate::srv::{app, db, invalid, space_topic};
    body::manager(&user.0, space).await?;
    let name = chat_model::text::name(&name).map_err(invalid("name"))?;
    app().db.rename_category(space, category, &name).await.map_err(db)?;
    let categories = app().db.space(space).await.map_err(db)?.categories;
    app().bus.publish(vec![space_topic(space)], Event::CategoriesChanged { space, categories }).await;
    Ok(())
}

/// Delete a category; its channels move to the top.
#[server]
pub async fn delete_category(space: Id, category: Id, user: Auth<Principal>) -> Answer<()> {
    use chat_model::live::Event;

    use crate::srv::{app, db, space_topic};
    body::manager(&user.0, space).await?;
    let a = app();
    a.db.delete_category(space, category).await.map_err(db)?;
    let s = a.db.space(space).await.map_err(db)?;
    let channels = a.db.space_channels(space).await.map_err(db)?;
    let users = a.db.users(&s.members.keys().copied().collect::<Vec<_>>()).await.map_err(db)?;
    a.bus.publish(vec![space_topic(space)], Event::SpaceUpserted { space: s, channels, users }).await;
    Ok(())
}

/// The caller's own order of their spaces, for the switcher.
#[server]
pub async fn set_space_order(spaces: Vec<Id>, user: Auth<Principal>) -> Answer<()> {
    use chat_model::live::Event;

    use crate::srv::{app, db, me};
    let account = me(&user.0).await?;
    app().db.set_space_order(account.id(), &spaces).await.map_err(db)?;
    app().bus.to_user(account.id(), Event::SpaceOrder { spaces }).await;
    Ok(())
}

/// Mute or unmute a space or channel for the caller.
#[server]
pub async fn set_muted(target: Id, muted: bool, user: Auth<Principal>) -> Answer<()> {
    use chat_model::live::Event;

    use crate::srv::{app, db, me};
    let account = me(&user.0).await?;
    app().db.set_muted(account.id(), target, muted).await.map_err(db)?;
    app().bus.to_user(account.id(), Event::MutedChanged { target, muted }).await;
    Ok(())
}