//! What sits over everything: dialogs, a person's profile card, the media
//! viewer, settings, the incoming-call card, and the connection banner.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use chat_model::{ChannelKind, Id, Invite, Relation};
use icons_lucide::{CHECK, COPY, HASH, VOLUME_2, X};
use idea_ui::{
    tone, typography_kind, variant, Adornment, AvatarSize, Button, Field, Icon, IdeaThemeRef, Image, ListItem, Modal,
    SegmentOption, SegmentedControl, Spinner, SpinnerSize, Tag, Typography,
};
use runtime_core::{
    component, memo, rx, signal, stylesheet, ui, AlignItems, Element, FlexDirection, FlexWrap, FontWeight,
    JustifyContent, Length, Memo, Position, ScopeAlive, Signal,
};

use crate::bits::{Action, PersonAvatar, RowLabel};
use crate::calls::Ringing;
use crate::context::ProfilePanel;
use crate::settings::SettingsModal;
use crate::forms::{cb, cb1, on_enter, set, Form};
use crate::platform;
use crate::shell::{go, open_space};
use crate::store::{store, Conn, Dialog, Place};

/// The latest `Some` a slot held. A modal driven by the slot keeps showing
/// it while it animates out after the slot goes back to `None`.
pub(crate) fn held<T: Clone + PartialEq + 'static>(slot: Signal<Option<T>>) -> Memo<Option<T>> {
    let last: Rc<RefCell<Option<T>>> = Rc::new(RefCell::new(None));
    memo(move || {
        if let Some(v) = slot.get() {
            *last.borrow_mut() = Some(v);
        }
        last.borrow().clone()
    })
}

/// Open (or make) the conversation with someone and go there.
pub fn message_person(user: Id) {
    let s = store();
    if let Some(c) = s.peek(|st| st.direct_with(user).map(|c| c.id)) {
        s.ui().profile.set(None);
        go(Place::Direct(c));
        return;
    }
    // Session-wide: the reply navigates, so it must land even when the
    // button that asked (a profile card, a friend row) has gone by then.
    crate::forms::session(chat_api::channels::open_direct(user), move |r| match r {
        Ok(c) => {
            store().ui().profile.set(None);
            go(Place::Direct(c.id));
        }
        Err(e) => crate::forms::toast(&e),
    });
}

/// Call someone: open the conversation and start its call.
pub fn call_person(user: Id) {
    // Session-wide, like `message_person`: the call outlives whatever started it.
    crate::forms::session(chat_api::channels::open_direct(user), move |r| match r {
        Ok(c) => {
            store().ui().profile.set(None);
            go(Place::Direct(c.id));
            crate::calls::join(c.id);
        }
        Err(e) => crate::forms::toast(&e),
    });
}

stylesheet! {
    Banner<IdeaThemeRef> {
        base(t) {
            position: Position::Absolute,
            top: 10.0,
            left: 0.0,
            right: 0.0,
            align_items: AlignItems::Center,
            pointer_events: runtime_core::PointerEvents::None,
        }
    }
}

#[component]
pub fn Overlays() -> Element {
    let conn = store().conn();
    ui! {
        Dialogs()
        ProfileCard()
        Viewer()
        SettingsModal()
        Ringing()
        if conn.get() == Conn::Reconnecting {
            view(style = Banner()) {
                Tag(
                    label = "Reconnecting… messages will catch up".to_string(),
                    tone = tone::Warning,
                    variant = variant::Soft,
                    leading = Adornment::element(|| ui! { Spinner(size = SpinnerSize::Small) }),
                )
            }
        }
    }
}

stylesheet! {
    Sheet<()> {
        base(_t) {
            flex_direction: FlexDirection::Column,
            gap: 14.0,
        }
    }
}

stylesheet! {
    SheetHead<()> {
        base(_t) {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::FlexStart,
            justify_content: JustifyContent::SpaceBetween,
            gap: 12.0,
        }
    }
}

stylesheet! {
    Buttons<()> {
        base(_t) {
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::FlexEnd,
            gap: 8.0,
            flex_wrap: FlexWrap::Wrap,
        }
    }
}

/// A dialog's title, what it is for, and its close button: the modal's
/// fixed header.
#[component]
fn DialogHead(#[prop(required)] dialog: Dialog) -> Element {
    let ui = store().ui();
    let (title, blurb) = match dialog {
        Dialog::CreateSpace => ("Create a space".to_string(), "A home for a group: channels to talk in, rooms to meet in."),
        Dialog::JoinSpace => ("Join a space".to_string(), "Paste an invite link or code."),
        Dialog::Invite(space) => {
            let name = store().peek(|st| st.spaces.get(&space).map(|s| s.name.clone()).unwrap_or_default());
            (format!("Invite people to {name}"), "Anyone with the link can join.")
        }
        Dialog::CreateChannel { .. } => ("Create a channel".to_string(), ""),
        Dialog::NewMessage => ("New message".to_string(), "Pick one person, or a few for a group."),
        Dialog::AddFriend => ("Add a friend".to_string(), "Add someone by their username."),
        Dialog::StartThread { .. } => ("Start a thread".to_string(), "A side conversation, listed under its channel."),
    };
    let has_blurb = !blurb.is_empty();
    ui! {
        view(style = SheetHead()) {
            view(style = RowLabel()) {
                Typography(content = title, kind = typography_kind::H5)
                if has_blurb {
                    Typography(content = blurb.to_string(), muted = true, kind = typography_kind::BodySm)
                }
            }
            Action(icon = X, label = "Close".to_string(), on_click = cb(move || ui.dialog.set(None)))
        }
    }
}

/// The open dialog. The modal stays mounted and follows `ui.dialog`, so it
/// animates out when the dialog closes.
#[component]
fn Dialogs() -> Element {
    let ui = store().ui();
    let shown = held(ui.dialog);
    let close = cb(move || ui.dialog.set(None));
    // Each dialog's buttons stay in its body, not a `footer`: they act on
    // state the body builds fresh on each open, which a footer can't reach.
    ui! {
        Modal(
            open = rx!(ui.dialog.get().is_some()),
            width = rx!(if matches!(shown.get(), Some(Dialog::NewMessage)) { 480.0 } else { 440.0 }),
            on_dismiss = Some(close),
            header = move || ui! { if let Some(d) = shown.get() { DialogHead(dialog = d) } },
            content = move || ui! { if let Some(d) = shown.get() { DialogBody(dialog = d) } },
        )
    }
}

#[component]
fn DialogBody(#[prop(required)] dialog: Dialog) -> Element {
    match dialog {
        Dialog::CreateSpace => ui! { CreateSpace() },
        Dialog::JoinSpace => ui! { JoinSpace() },
        Dialog::Invite(space) => ui! { InviteDialog(space = space) },
        Dialog::CreateChannel { space, voice, category } => ui! { CreateChannel(space = space, voice = voice, category = category) },
        Dialog::NewMessage => ui! { NewMessage() },
        Dialog::AddFriend => ui! { AddFriend() },
        Dialog::StartThread { channel, from } => ui! { StartThread(channel = channel, from = from) },
    }
}

#[component]
fn CreateSpace() -> Element {
    let ui = store().ui();
    let name = signal(String::new());
    let form = Form::new();
    let make = cb(move || form.submit(chat_api::spaces::create_space(name.peek()), move |space| {
        ui.dialog.set(None);
        open_space(space);
    }));
    ui! {
        view(style = Sheet()) {
            Field(label = Some("Name".to_string()), value = name, on_change = set(name), autofocus = true, placeholder = Some("Book club".to_string()), error = rx!(form.error("name").or(form.general.get())), on_key_down = on_enter(make.clone()))
            view(style = Buttons()) {
                Button(label = "Join one instead".to_string(), variant = variant::Ghost, tone = tone::Neutral, on_click = cb(move || ui.dialog.set(Some(Dialog::JoinSpace))))
                Button(label = "Create".to_string(), on_click = make, loading = rx!(form.busy.get()))
            }
        }
    }
}

#[component]
fn JoinSpace() -> Element {
    let ui = store().ui();
    let code = signal(String::new());
    let form = Form::new();
    let join = cb(move || form.submit(chat_api::spaces::join_space(code.peek()), move |space| {
        ui.dialog.set(None);
        open_space(space);
    }));
    ui! {
        view(style = Sheet()) {
            Field(label = Some("Invite".to_string()), value = code, on_change = set(code), autofocus = true, placeholder = Some("https://…/invite/abc123 or abc123".to_string()), error = rx!(form.error("code").or(form.general.get())), on_key_down = on_enter(join.clone()))
            view(style = Buttons()) {
                Button(label = "Create one instead".to_string(), variant = variant::Ghost, tone = tone::Neutral, on_click = cb(move || ui.dialog.set(Some(Dialog::CreateSpace))))
                Button(label = "Join".to_string(), on_click = join, loading = rx!(form.busy.get()))
            }
        }
    }
}

stylesheet! {
    // A read-only copy box: idea-ui's Field has no read-only mode, and a
    // disabled one would grey out the link people are meant to copy.
    LinkBox<IdeaThemeRef> {
        base(t) {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            gap: 8.0,
            padding_left: 12.0,
            padding_right: 6.0,
            padding_top: 6.0,
            padding_bottom: 6.0,
            border_radius: 10.0,
            background: t.color.background(),
            border_width: 1.0,
            border_color: t.color.border(),
        }
    }
}

fn invite_link(code: &str) -> String {
    format!("{}/invite/{code}", platform::server_url().trim_end_matches('/'))
}

#[component]
fn InviteDialog(#[prop(static)] space: Id) -> Element {
    let invite: Signal<Option<Invite>> = signal(None);
    let expiry = signal("7d".to_string());
    let copied = signal(false);
    let error: Signal<Option<String>> = signal(None);
    let alive = ScopeAlive::current();
    let make = {
        let alive = alive.clone();
        move |which: String| {
            let hours = match which.as_str() {
                "1d" => Some(24),
                "7d" => Some(24 * 7),
                _ => None,
            };
            copied.set(false);
            runtime_core::spawn_then_in(&alive, chat_api::spaces::create_invite(space, None, hours), move |r| match r {
                Ok(i) => {
                    error.set(None);
                    invite.set(Some(i));
                }
                Err(e) => error.set(Some(chat_api::describe(&e))),
            });
        }
    };
    make(expiry.peek());
    let on_expiry = cb1(move |v: String| {
        expiry.set(v.clone());
        make(v);
    });
    let copy = cb(move || {
        if let Some(i) = invite.peek() {
            let link = invite_link(&i.code);
            runtime_core::spawn_then_in(&alive, async move { clipboard::set_text(&link).await }, move |r| {
                if r.is_ok() {
                    copied.set(true);
                }
            });
        }
    });
    ui! {
        view(style = Sheet()) {
            view(style = LinkBox()) {
                view(style = RowLabel()) {
                    Typography(content = rx!(invite.get().map(|i| invite_link(&i.code)).unwrap_or_else(|| "Making a link…".to_string())), lines = Some(1), font = Some(crate::forms::mono()), kind = typography_kind::BodySm)
                }
                Button(label = rx!(if copied.get() { "Copied".to_string() } else { "Copy".to_string() }), size = idea_ui::size::Sm, leading_icon = rx!(Some(if copied.get() { CHECK } else { COPY })), on_click = copy)
            }
            if error.get().is_some() {
                Typography(content = rx!(error.get().unwrap_or_default()), tone = Some(tone::Danger.into()), kind = typography_kind::BodySm)
            }
            Typography(content = "LINK EXPIRES".to_string(), kind = typography_kind::Overline, muted = true)
            SegmentedControl(value = rx!(expiry.get()), on_change = on_expiry, options = vec![
                SegmentOption::new("1d", "1 day".to_string()),
                SegmentOption::new("7d", "7 days".to_string()),
                SegmentOption::new("never", "Never".to_string()),
            ])
        }
    }
}

#[component]
fn CreateChannel(#[prop(static)] space: Id, #[prop(static)] voice: bool, #[prop(static, default = None)] category: Option<Id>) -> Element {
    let ui = store().ui();
    let kind = signal(if voice { "voice".to_string() } else { "text".to_string() });
    let name = signal(String::new());
    let form = Form::new();
    let make = cb(move || {
        let k = if kind.peek() == "voice" { ChannelKind::Voice } else { ChannelKind::Text };
        form.submit(chat_api::channels::create_channel(space, k, name.peek(), category), move |c| {
            ui.dialog.set(None);
            go(Place::Channel { space, channel: c.id });
        });
    });
    ui! {
        view(style = Sheet()) {
            SegmentedControl(value = rx!(kind.get()), on_change = cb1(move |v: String| kind.set(v)), block = true, options = vec![
                SegmentOption::new("text", "Text".to_string()).leading(idea_ui::Adornment::Icon(HASH)),
                SegmentOption::new("voice", "Voice".to_string()).leading(idea_ui::Adornment::Icon(VOLUME_2)),
            ])
            Typography(content = rx!(if kind.get() == "voice" { "Hang out together with voice, video and screen sharing.".to_string() } else { "Send messages, files and threads.".to_string() }), kind = typography_kind::BodySm, muted = true)
            Field(label = Some("Name".to_string()), value = name, on_change = set(name), autofocus = true, placeholder = Some("new-channel".to_string()), error = rx!(form.error("name").or(form.general.get())), on_key_down = on_enter(make.clone()))
            view(style = Buttons()) {
                Button(label = "Create channel".to_string(), on_click = make, loading = rx!(form.busy.get()))
            }
        }
    }
}

stylesheet! {
    PickList<()> {
        base(_t) {
            flex_direction: FlexDirection::Column,
            max_height: 320.0,
        }
    }
}

stylesheet! {
    Trail<()> {
        base(_t) {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            gap: 8.0,
        }
    }
}

/// Start a conversation: pick one person for a direct message, or several
/// for a group.
#[component]
fn NewMessage() -> Element {
    let s = store();
    let ui = s.ui();
    let query = signal(String::new());
    let picked: Signal<BTreeSet<Id>> = signal(BTreeSet::new());
    let people = {
        let s = s.clone();
        memo(move || {
            let q = query.get().to_lowercase();
            s.read(|st| {
                let me = st.me_id();
                let mut out: Vec<Id> = st
                    .users
                    .values()
                    .filter(|u| Some(u.id) != me && st.relations.get(&u.id) != Some(&Relation::Blocked))
                    .filter(|u| q.is_empty() || u.handle.contains(&q) || u.display_name.to_lowercase().contains(&q))
                    .map(|u| u.id)
                    .collect();
                // Friends first, then by name.
                out.sort_by_cached_key(|u| (st.relations.get(u) != Some(&Relation::Friend), st.display_name(*u).to_lowercase()));
                out.truncate(30);
                out
            })
        })
    };
    let form = Form::new();
    let start = cb(move || {
        let chosen: Vec<Id> = picked.peek().into_iter().collect();
        match chosen.as_slice() {
            [] => {}
            [one] => {
                ui.dialog.set(None);
                message_person(*one);
            }
            many => form.submit(chat_api::channels::create_group(many.to_vec(), String::new()), move |c| {
                ui.dialog.set(None);
                go(Place::Direct(c.id));
            }),
        }
    });
    let label = memo(move || match picked.get().len() {
        0 => "Pick someone".to_string(),
        1 => "Message".to_string(),
        n => format!("Start a group of {}", n + 1),
    });
    ui! {
        view(style = Sheet()) {
            Field(value = query, on_change = set(query), autofocus = true, placeholder = Some("Search by name or username".to_string()), accessibility_label = Some("Search people".to_string()))
            scroll_view(style = PickList()) {
                for user in people, key = user.to_string() {
                    PersonPick(user = user, picked = picked)
                }
            }
            if form.general.get().is_some() {
                Typography(content = rx!(form.general.get().unwrap_or_default()), tone = Some(tone::Danger.into()), kind = typography_kind::BodySm)
            }
            view(style = Buttons()) {
                Button(label = rx!(label.get()), on_click = start, disabled = rx!(picked.get().is_empty()), loading = rx!(form.busy.get()))
            }
        }
    }
}

#[component]
fn PersonPick(#[prop(static)] user: Id, #[prop(required)] picked: Signal<BTreeSet<Id>>) -> Element {
    let s = store();
    let (name, handle) = s.peek(|st| st.users.get(&user).map(|u| (u.display_name.clone(), u.handle.clone())).unwrap_or_default());
    let on = memo(move || picked.get().contains(&user));
    let toggle = cb(move || {
        let mut p = picked.peek();
        if !p.remove(&user) {
            p.insert(user);
        }
        picked.set(p);
    });
    ui! {
        ListItem(
            label = name,
            on_press = Some(toggle),
            active = rx!(on.get()),
            leading = Some(ui! { PersonAvatar(user = user, size = AvatarSize::Sm) }),
            trailing = Some(ui! {
                view(style = Trail()) {
                    Typography(content = format!("@{handle}"), kind = typography_kind::Caption, muted = true, lines = Some(1))
                    if on.get() {
                        Icon(data = CHECK, size = 18.0, tone = Some(tone::Primary.into()))
                    }
                }
            }),
        )
    }
}

#[component]
fn AddFriend() -> Element {
    let handle = signal(String::new());
    let form = Form::new();
    let sent: Signal<Option<String>> = signal(None);
    let add = cb(move || {
        let h = handle.peek();
        form.submit(chat_api::people::add_friend(h.clone()), move |r| {
            sent.set(Some(match r {
                Relation::Friend => format!("You and @{} are now friends.", h.trim_start_matches('@')),
                _ => format!("Request sent to @{}.", h.trim_start_matches('@')),
            }));
            handle.set(String::new());
        });
    });
    ui! {
        view(style = Sheet()) {
            Field(label = Some("Username".to_string()), value = handle, on_change = set(handle), autofocus = true, placeholder = Some("username".to_string()), leading = idea_ui::Adornment::Element(std::rc::Rc::new(|| ui! { Typography(content = "@".to_string(), muted = true) })), error = rx!(form.error("handle").or(form.general.get())), on_key_down = on_enter(add.clone()))
            if sent.get().is_some() {
                Typography(content = rx!(sent.get().unwrap_or_default()), tone = Some(tone::Success.into()), kind = typography_kind::BodySm)
            }
            view(style = Buttons()) {
                Button(label = "Send request".to_string(), on_click = add, loading = rx!(form.busy.get()))
            }
        }
    }
}

#[component]
fn StartThread(#[prop(static)] channel: Id, #[prop(static, default = None)] from: Option<Id>) -> Element {
    let s = store();
    let ui = s.ui();
    let suggested = from
        .and_then(|m| s.message(channel, m))
        .map(|m| chat_model::text::plain(&m.body, |u| s.peek(|st| st.display_name(u)), |_| String::new(), |r| s.peek(|st| st.role_label(r)), 40))
        .unwrap_or_default();
    let name = signal(suggested);
    let form = Form::new();
    let space = s.peek(|st| st.channels.get(&channel).and_then(|c| c.space));
    let make = cb(move || form.submit(chat_api::channels::create_thread(channel, name.peek(), from), move |t| {
        ui.dialog.set(None);
        if let Some(space) = space {
            go(Place::Channel { space, channel: t.id });
        }
    }));
    ui! {
        view(style = Sheet()) {
            Field(label = Some("Thread name".to_string()), value = name, on_change = set(name), autofocus = true, error = rx!(form.error("name").or(form.general.get())), on_key_down = on_enter(make.clone()))
            view(style = Buttons()) {
                Button(label = "Start thread".to_string(), on_click = make, loading = rx!(form.busy.get()))
            }
        }
    }
}

/// Someone's profile, over whatever is on screen.
#[component]
fn ProfileCard() -> Element {
    let ui = store().ui();
    let shown = held(ui.profile);
    ui! {
        Modal(
            open = rx!(ui.profile.get().is_some()),
            width = 360.0,
            on_dismiss = Some(cb(move || ui.profile.set(None))),
            content = move || ui! { if let Some(user) = shown.get() { ProfilePanel(user = user) } },
        )
    }
}

stylesheet! {
    ViewerBox<()> {
        base(_t) {
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
        }
    }
}

stylesheet! {
    ViewerBar<()> {
        base(_t) {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            gap: 8.0,
            width: Length::pct(100.0),
        }
    }
}

/// An image, as large as the window allows.
#[component]
fn Viewer() -> Element {
    let ui = store().ui();
    let shown = held(ui.viewer);
    ui! {
        Modal(
            open = rx!(ui.viewer.get().is_some()),
            width = 960.0,
            on_dismiss = Some(cb(move || ui.viewer.set(None))),
            header = move || ui! { if let Some(file) = shown.get() { ViewerHead(file = file) } },
            content = move || ui! { if let Some(file) = shown.get() { ViewerImage(file = file) } },
        )
    }
}

#[component]
fn ViewerHead(#[prop(required)] file: chat_model::Attachment) -> Element {
    let ui = store().ui();
    let url = platform::absolute(&file.url);
    ui! {
        view(style = ViewerBar()) {
            view(style = RowLabel()) { Typography(content = file.name.clone(), weight = Some(FontWeight::Medium), lines = Some(1)) }
            link(external = url) { Typography(content = "Open original".to_string(), tone = Some(tone::Primary.into()), kind = typography_kind::BodySm) }
            Action(icon = X, label = "Close".to_string(), on_click = cb(move || ui.viewer.set(None)))
        }
    }
}

#[component]
fn ViewerImage(#[prop(required)] file: chat_model::Attachment) -> Element {
    let url = platform::absolute(&file.url);
    ui! {
        view(style = ViewerBox()) {
            Image(src = url, alt = file.name.clone(), width = Some(900.0), height = Some(600.0))
        }
    }
}
