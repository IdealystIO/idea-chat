//! Group policy (spec §9): the roles a group defines, who holds them, what
//! each may do to the group, and each service's rules.
//!
//! Roles are the app's own. A group names up to 64 of them; role 0,
//! [`Role::EVERYONE`], is held by every member without being assigned, and
//! a member may hold any number of the others. Every permission is a set of
//! roles, and a member has it when they hold any role in the set.
//!
//! The policy lives in the group's GroupContext, so every member holds the
//! same one, and so does the server: commits are sent in the clear, which is
//! what lets a server enforce `may_send` without reading anything. Members
//! check every commit against the policy of the epoch it applies to
//! ([`Policy::check`]); one that fails never becomes an epoch.

use std::collections::BTreeMap;

use crate::service::ServiceId;
use crate::wire::{Reader, Writer};
use crate::{Error, Result, UserId};

/// A role a group defines, numbered 0–63.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Role(pub u8);

impl Role {
    /// Held by every member.
    pub const EVERYONE: Role = Role(0);
    pub const MAX: u8 = 63;
}

/// A set of roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Roles(u64);

impl Roles {
    pub const NONE: Roles = Roles(0);
    /// Every member: the set holding only [`Role::EVERYONE`].
    pub const EVERYONE: Roles = Roles(1);

    pub fn of(roles: &[Role]) -> Roles {
        Roles(roles.iter().fold(0, |m, r| m | 1u64 << (r.0 & Role::MAX)))
    }
    pub fn contains(self, role: Role) -> bool {
        role.0 <= Role::MAX && self.0 & (1u64 << role.0) != 0
    }
    pub fn intersects(self, other: Roles) -> bool {
        self.0 & other.0 != 0
    }
    pub fn with(self, role: Role) -> Roles {
        Roles(self.0 | Roles::of(&[role]).0)
    }
    pub fn iter(self) -> impl Iterator<Item = Role> {
        (0..=Role::MAX).filter(move |r| self.0 & (1u64 << r) != 0).map(Role)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum History {
    /// Newcomers read what came before them.
    Full,
    /// Newcomers read from when they joined.
    None,
}

/// When a checkpoint counts as trusted (§7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustRule {
    /// Distinct people who must agree, the poster included.
    pub people: u8,
    /// Or: anyone holding one of these roles agreeing is enough.
    pub or_any_of: Roles,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServicePolicy {
    pub may_send: Roles,
    // Stateful services only.
    pub history: History,
    /// Seconds between key-update commits; none for no schedule.
    pub rotate_every: Option<u32>,
    /// Records between checkpoints; none for no checkpoints.
    pub checkpoint_every: Option<u32>,
    pub may_checkpoint: Roles,
    pub trust_checkpoint: TrustRule,
}

impl Default for ServicePolicy {
    /// Everyone may send and checkpoint; history is shared; a checkpoint
    /// needs two people. An app sets what it wants instead.
    fn default() -> Self {
        ServicePolicy {
            may_send: Roles::EVERYONE,
            history: History::Full,
            rotate_every: None,
            checkpoint_every: None,
            may_checkpoint: Roles::EVERYONE,
            trust_checkpoint: TrustRule { people: 2, or_any_of: Roles::NONE },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// What the group calls its roles. [`Role::EVERYONE`] needs no entry.
    pub names: BTreeMap<Role, String>,
    /// The roles each member holds besides [`Role::EVERYONE`].
    pub members: BTreeMap<UserId, Roles>,
    pub may_add: Roles,
    pub may_remove: Roles,
    /// May have the server drop anyone's stored records (spec §11.1).
    pub may_moderate: Roles,
    pub may_change_policy: Roles,
    pub services: BTreeMap<ServiceId, ServicePolicy>,
}

/// What a commit does, as the policy needs to see it.
#[derive(Debug, Clone, Default)]
pub struct Change {
    pub committer: UserId,
    /// Each proposal's author, and what it does.
    pub proposals: Vec<(UserId, Proposal)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proposal {
    Add(UserId),
    /// The user whose leaf is removed.
    Remove(UserId),
    /// The policy or the services table changes.
    Extensions,
}

/// The role [`Policy::new`] gives a group's creator.
pub const OWNER: Role = Role(1);

impl Policy {
    /// A group `owner` made: one role, `owner`, which they hold and which
    /// alone may add, remove, moderate and change the policy.
    pub fn new(owner: &str) -> Policy {
        let only_owner = Roles::of(&[OWNER]);
        Policy {
            names: BTreeMap::from([(OWNER, "owner".to_string())]),
            members: BTreeMap::from([(owner.to_string(), only_owner)]),
            may_add: only_owner,
            may_remove: only_owner,
            may_moderate: only_owner,
            may_change_policy: only_owner,
            services: BTreeMap::new(),
        }
    }

    /// Every role `user` holds, [`Role::EVERYONE`] included.
    pub fn roles_of(&self, user: &str) -> Roles {
        self.members.get(user).copied().unwrap_or_default().with(Role::EVERYONE)
    }

    /// Whether `user` holds any role in `set`.
    pub fn may(&self, user: &str, set: Roles) -> bool {
        self.roles_of(user).intersects(set)
    }

    pub fn service(&self, id: ServiceId) -> ServicePolicy {
        self.services.get(&id).cloned().unwrap_or_default()
    }

    /// Whether this policy allows `change`. Leaving is always allowed:
    /// removing one's own leaf needs no role.
    pub fn check(&self, change: &Change) -> Result<()> {
        for (author, p) in &change.proposals {
            let ok = match p {
                Proposal::Add(_) => self.may(author, self.may_add),
                Proposal::Remove(target) => target == author || self.may(author, self.may_remove),
                Proposal::Extensions => self.may(author, self.may_change_policy),
            };
            if !ok {
                return Err(Error::NotAllowed(format!("{author} may not {p:?}")));
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.u16(self.names.len() as u16);
        for (r, name) in &self.names {
            w.u8(r.0).str(name);
        }
        w.u32(self.members.len() as u32);
        for (u, roles) in &self.members {
            w.str(u).u64(roles.0);
        }
        w.u64(self.may_add.0).u64(self.may_remove.0).u64(self.may_moderate.0).u64(self.may_change_policy.0);
        w.u16(self.services.len() as u16);
        for (id, s) in &self.services {
            w.u16(*id).u64(s.may_send.0);
            w.u8(match s.history {
                History::Full => 0,
                History::None => 1,
            });
            w.u32(s.rotate_every.unwrap_or(0)).u32(s.checkpoint_every.unwrap_or(0));
            w.u64(s.may_checkpoint.0).u8(s.trust_checkpoint.people).u64(s.trust_checkpoint.or_any_of.0);
        }
        w.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Policy> {
        let mut r = Reader::new(bytes, "policy");
        let nonzero = |v: u32| (v != 0).then_some(v);
        let mut names = BTreeMap::new();
        for _ in 0..r.u16()? {
            let role = r.u8()?;
            if role > Role::MAX {
                return Err(Error::Malformed("role"));
            }
            names.insert(Role(role), r.str()?);
        }
        let mut members = BTreeMap::new();
        for _ in 0..r.u32()? {
            let u = r.str()?;
            members.insert(u, Roles(r.u64()?));
        }
        let (may_add, may_remove, may_moderate, may_change_policy) = (Roles(r.u64()?), Roles(r.u64()?), Roles(r.u64()?), Roles(r.u64()?));
        let mut services = BTreeMap::new();
        for _ in 0..r.u16()? {
            let id = r.u16()?;
            let may_send = Roles(r.u64()?);
            let history = match r.u8()? {
                0 => History::Full,
                1 => History::None,
                _ => return Err(Error::Malformed("history")),
            };
            let s = ServicePolicy {
                may_send,
                history,
                rotate_every: nonzero(r.u32()?),
                checkpoint_every: nonzero(r.u32()?),
                may_checkpoint: Roles(r.u64()?),
                trust_checkpoint: TrustRule { people: r.u8()?, or_any_of: Roles(r.u64()?) },
            };
            services.insert(id, s);
        }
        r.done()?;
        Ok(Policy { names, members, may_add, may_remove, may_moderate, may_change_policy, services })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOD: Role = Role(2);

    fn policy() -> Policy {
        let mut p = Policy::new("owner@id");
        p.names.insert(MOD, "moderator".into());
        p.members.insert("mod@id".into(), Roles::of(&[MOD]));
        p.may_add = Roles::of(&[OWNER, MOD]);
        p.may_remove = Roles::of(&[OWNER, MOD]);
        p.services.insert(1, ServicePolicy { history: History::None, checkpoint_every: Some(500), ..Default::default() });
        p
    }

    fn change(author: &str, p: Proposal) -> Change {
        Change { committer: author.into(), proposals: vec![(author.into(), p)] }
    }

    #[test]
    fn round_trips() {
        assert_eq!(Policy::decode(&policy().encode()).unwrap(), policy());
    }

    #[test]
    fn everyone_holds_everyone_and_roles_add_up() {
        let p = policy();
        assert_eq!(p.roles_of("stranger@id"), Roles::EVERYONE);
        assert!(p.roles_of("mod@id").contains(MOD) && p.roles_of("mod@id").contains(Role::EVERYONE));
        assert!(p.may("mod@id", Roles::of(&[MOD])));
        assert!(!p.may("member@id", Roles::of(&[MOD])));
        assert!(p.may("member@id", Roles::EVERYONE));
        assert_eq!(Roles::of(&[OWNER, MOD]).iter().collect::<Vec<_>>(), [OWNER, MOD]);
    }

    #[test]
    fn roles_gate_changes() {
        let p = policy();
        assert!(p.check(&change("mod@id", Proposal::Add("x@id".into()))).is_ok());
        assert!(p.check(&change("member@id", Proposal::Add("x@id".into()))).is_err());
        assert!(p.check(&change("mod@id", Proposal::Remove("member@id".into()))).is_ok());
        assert!(p.check(&change("member@id", Proposal::Remove("mod@id".into()))).is_err());
        assert!(p.check(&change("mod@id", Proposal::Extensions)).is_err());
        assert!(p.check(&change("owner@id", Proposal::Extensions)).is_ok());
    }

    #[test]
    fn anyone_may_leave() {
        assert!(policy().check(&change("member@id", Proposal::Remove("member@id".into()))).is_ok());
    }

    #[test]
    fn every_proposal_is_checked_against_its_author() {
        let p = policy();
        let c = Change {
            committer: "mod@id".into(),
            proposals: vec![("mod@id".into(), Proposal::Add("x@id".into())), ("member@id".into(), Proposal::Add("y@id".into()))],
        };
        assert!(p.check(&c).is_err());
    }
}
