//! The message box: what you are replying to, the files you are sending, a
//! picker for the person you are `@`-mentioning, and the text — Enter sends,
//! Shift+Enter starts a new line.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use chat_api::files::Purpose;
use chat_model::{Attachment, Id};
use icons_lucide::{FILE, PAPERCLIP, SEND_HORIZONTAL, X};
use idea_ui::{
    tone, typography_kind, variant, Adornment, AvatarSize, IdeaThemeRef, MenuItem, SelectStyles, Spinner, SpinnerSize,
    Tag, Typography,
};
use runtime_core::{
    component, memo, signal, stylesheet, ui, AlignItems, Element, FlexDirection, FlexWrap, JustifyContent, KeyOutcome,
    Position, ReadSignal, ScopeAlive, Signal, TextAreaHandle, WriteSignal,
};

use crate::bits::{Action, PersonAvatar, RowLabel};
use crate::forms::cb;
use crate::platform::now_ms;
use crate::store::store;

thread_local! {
    /// Each channel's unsent text, kept while you look elsewhere.
    static DRAFTS: RefCell<HashMap<Id, String>> = RefCell::new(HashMap::new());
    /// The live text box per channel, to focus from elsewhere (Reply), with
    /// the mount it belongs to — an unmount removes only its own entry.
    static BOXES: RefCell<HashMap<Id, (u64, TextAreaHandle)>> = RefCell::new(HashMap::new());
    /// Mints composer mounts and pending-upload keys: unique per session.
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

fn next_id() -> u64 {
    NEXT.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    })
}

/// Put the cursor in a channel's message box.
pub fn focus(channel: Id) {
    BOXES.with(|b| {
        if let Some((_, h)) = b.borrow().get(&channel) {
            h.focus();
        }
    });
}

fn keep(channel: Id, v: String) {
    DRAFTS.with(|d| {
        d.borrow_mut().insert(channel, v);
    });
}

stylesheet! {
    Dock<()> {
        base(_t) {
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Column,
            padding_left: 16.0,
            padding_right: 16.0,
            padding_bottom: 14.0,
            gap: 6.0,
            position: Position::Relative,
        }
    }
}

stylesheet! {
    BoxShape<IdeaThemeRef> {
        base(t) {
            flex_direction: FlexDirection::Column,
            border_radius: 12.0,
            background: t.color.background(),
            border_width: 1.0,
            border_color: t.color.border(),
        }
    }
}

stylesheet! {
    InputRow<()> {
        base(_t) {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::FlexEnd,
            gap: 4.0,
            padding_left: 6.0,
            padding_right: 6.0,
            padding_top: 6.0,
            padding_bottom: 6.0,
        }
    }
}

stylesheet! {
    Input<IdeaThemeRef> {
        base(t) {
            flex_grow: 1.0,
            flex_basis: 0.0,
            min_width: 0.0,
            min_height: 36.0,
            padding_left: 6.0,
            padding_right: 6.0,
            padding_top: 8.0,
            padding_bottom: 8.0,
            font_size: 15.0,
            color: t.color.text(),
            background: runtime_core::Color("transparent".into()),
            border_width: 0.0,
        }
    }
}

stylesheet! {
    Banner<IdeaThemeRef> {
        base(t) {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            gap: 8.0,
            padding_left: 12.0,
            padding_right: 6.0,
            padding_top: 4.0,
            padding_bottom: 4.0,
            border_bottom_width: 1.0,
            border_color: t.color.border(),
        }
    }
}

stylesheet! {
    Pending<()> {
        base(_t) {
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            gap: 8.0,
            padding_left: 10.0,
            padding_right: 10.0,
            padding_top: 10.0,
        }
    }
}

stylesheet! {
    Hint<()> {
        base(_t) {
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::SpaceBetween,
            min_height: 18.0,
            padding_left: 4.0,
        }
    }
}

stylesheet! {
    /// Where the mention picker floats: over the box, across its width.
    PickerSlot<()> {
        base(_t) {
            position: Position::Absolute,
            left: 16.0,
            right: 16.0,
            bottom: 100.0,
        }
    }
}

/// A file on its way into a message.
#[derive(Debug, Clone, PartialEq)]
enum Upload {
    Sending { key: u64, name: String },
    Ready(Attachment),
    Failed { key: u64, name: String, why: String },
}

impl Upload {
    /// The pending row's key. Every state has its own: a kept key reuses the
    /// live row without rebuilding it, so a file that failed must not share
    /// its key with the spinner it was.
    fn key(&self) -> String {
        match self {
            Upload::Sending { key, .. } => format!("s{key}"),
            Upload::Failed { key, .. } => format!("f{key}"),
            Upload::Ready(a) => a.id.to_string(),
        }
    }
}

/// A file name cut to fit a pending pill (`Tag` labels don't ellipsize).
fn short_name(name: &str) -> String {
    const MAX: usize = 28;
    if name.chars().count() <= MAX {
        name.to_string()
    } else {
        format!("{}…", name.chars().take(MAX - 1).collect::<String>())
    }
}

/// The message box for `channel`, with what it may say in its placeholder.
#[component]
pub fn Composer(#[prop(static)] channel: Id, #[prop(static)] placeholder: String) -> Element {
    let s = store();
    let ui = s.ui();
    let draft = signal(DRAFTS.with(|d| d.borrow().get(&channel).cloned().unwrap_or_default()));
    let uploads: Signal<Vec<Upload>> = signal(Vec::new());
    let sending = signal(false);
    let last_typing = Rc::new(std::cell::Cell::new(0i64));
    // The people who can be mentioned here, filtered by what follows `@`.
    let audience = {
        let s = s.clone();
        memo(move || {
            s.read(|st| {
                let Some(c) = st.channels.get(&channel) else { return Vec::new() };
                let me = st.me_id();
                let ids: Vec<Id> = match c.space.and_then(|sp| st.spaces.get(&sp)) {
                    Some(space) => space.members.keys().copied().collect(),
                    None => c.members.clone(),
                };
                ids.into_iter().filter(|u| Some(*u) != me).filter_map(|u| st.users.get(&u).cloned()).collect::<Vec<_>>()
            })
        })
    };
    let picks = memo(move || {
        let text = draft.get();
        let Some(q) = chat_model::text::mention_query(&text) else { return Vec::new() };
        let q = q.to_lowercase();
        let mut found: Vec<(Id, String, String)> = audience
            .get()
            .into_iter()
            .filter(|u| u.handle.starts_with(&q) || u.display_name.to_lowercase().contains(&q))
            .map(|u| (u.id, u.display_name, u.handle))
            .collect();
        found.sort_by(|a, b| (!a.2.starts_with(&q), a.2.len()).cmp(&(!b.2.starts_with(&q), b.2.len())));
        found.truncate(6);
        found
    });
    let chosen = signal(0usize);
    let handle: Rc<RefCell<Option<TextAreaHandle>>> = Rc::new(RefCell::new(None));
    let mount = next_id();
    runtime_core::on_scope_drop(move || {
        BOXES.with(|b| {
            let mut b = b.borrow_mut();
            if b.get(&channel).is_some_and(|(m, _)| *m == mount) {
                b.remove(&channel);
            }
        });
    });

    let keep = move |v: String| keep(channel, v);
    let complete: Rc<dyn Fn(String)> = {
        let handle = handle.clone();
        Rc::new(move |h: String| {
            let text = draft.peek();
            if let Some(at) = text.rfind('@') {
                let next = format!("{}@{h} ", &text[..at]);
                draft.set(next.clone());
                keep(next);
            }
            chosen.set(0);
            if let Some(b) = handle.borrow().as_ref() {
                b.focus();
            }
        })
    };

    let send = {
        let s = s.clone();
        cb(move || {
            if sending.peek() {
                return;
            }
            let ready: Vec<Id> = uploads.peek().iter().filter_map(|u| if let Upload::Ready(a) = u { Some(a.id) } else { None }).collect();
            let still = uploads.peek().iter().any(|u| matches!(u, Upload::Sending { .. }));
            let body = draft.peek();
            if still || (body.trim().is_empty() && ready.is_empty()) {
                return;
            }
            let reply = ui.reply.peek().get(&channel).copied();
            sending.set(true);
            // Clear the box now, not on the reply: switching channel mid-send
            // unmounts this composer, and the kept draft must not come back.
            draft.set(String::new());
            keep(String::new());
            let s = s.clone();
            // Session-lifetime: the reply still lands (and an error restores
            // the text) after this composer is gone. Its own signals are
            // freed with it — writing one would panic — so they are touched
            // only while it is mounted; the draft map is what a remount reads.
            crate::forms::session(chat_api::messages::send(channel, body.clone(), reply, ready.clone()), move |r| {
                let mounted = sending.is_alive();
                if mounted {
                    sending.set(false);
                }
                match r {
                    Ok(message) => {
                        s.posted(message);
                        if mounted {
                            uploads.update(|u| u.iter().filter(|x| !matches!(x, Upload::Ready(a) if ready.contains(&a.id))).cloned().collect());
                        }
                        ui.reply.update(|m| {
                            let mut m = m.clone();
                            m.remove(&channel);
                            m
                        });
                    }
                    Err(e) => {
                        // Put the text back unless something new was typed.
                        if DRAFTS.with(|d| d.borrow().get(&channel).is_none_or(|t| t.is_empty())) {
                            keep(body.clone());
                            if mounted {
                                draft.set(body);
                            }
                        }
                        crate::forms::toast(&e);
                    }
                }
            });
        })
    };

    let on_change = {
        let s = s.clone();
        let last_typing = last_typing.clone();
        move |v: String| {
            if !v.trim().is_empty() && now_ms() - last_typing.get() > chat_api::live::TYPING_EVERY_MS {
                last_typing.set(now_ms());
                s.say_typing(channel);
            }
            chosen.set(0);
            keep(v.clone());
            draft.set(v);
        }
    };
    let on_key = {
        let send = send.clone();
        let complete = complete.clone();
        move |k: &runtime_core::KeyEvent| {
            let options = picks.peek();
            if !options.is_empty() {
                match k.key.as_str() {
                    "ArrowDown" => {
                        chosen.set((chosen.peek() + 1) % options.len());
                        return KeyOutcome::PreventDefault;
                    }
                    "ArrowUp" => {
                        chosen.set((chosen.peek() + options.len() - 1) % options.len());
                        return KeyOutcome::PreventDefault;
                    }
                    "Enter" | "Tab" => {
                        let pick = options.get(chosen.peek()).map(|p| p.2.clone()).unwrap_or_default();
                        complete(pick);
                        return KeyOutcome::PreventDefault;
                    }
                    _ => {}
                }
            }
            if k.key == "Enter" && !k.shift {
                send();
                return KeyOutcome::PreventDefault;
            }
            if k.key == "Escape" && ui.reply.peek().contains_key(&channel) {
                ui.reply.update(|m| {
                    let mut m = m.clone();
                    m.remove(&channel);
                    m
                });
                return KeyOutcome::PreventDefault;
            }
            KeyOutcome::Default
        }
    };
    // The raw text-area builder: idea-ui's Textarea takes no key handler, and
    // Enter-to-send needs one. Styled from the same tokens as everything else.
    let input: Element = {
        let handle = handle.clone();
        runtime_vocabulary::builders::text_area()
            .value(draft)
            .on_change(on_change)
            .on_key_down(on_key)
            .placeholder(placeholder.clone())
            .min_rows(1)
            .max_rows(10)
            .style(Input())
            .a11y(runtime_core::AccessibilityProps { label: Some(placeholder.clone()), ..Default::default() })
            .on_handle(move |h| {
                BOXES.with(|b| b.borrow_mut().insert(channel, (mount, h.clone())));
                *handle.borrow_mut() = Some(h);
            })
            .build()
    };

    let alive = ScopeAlive::current();
    let attach = cb(move || {
        let each = alive.clone();
        runtime_core::spawn_then_in(&alive, crate::uploads::pick(false, true), move |files| {
            for file in files {
                // A counter, not the clock: one pick brings several files at once.
                let key = next_id();
                let name = file.name().to_string();
                uploads.update(|u| {
                    let mut u = u.clone();
                    u.push(Upload::Sending { key, name: name.clone() });
                    u
                });
                runtime_core::spawn_then_in(&each, async move { crate::uploads::upload(&file, Purpose::Message).await }, move |r| {
                    uploads.update(|u| {
                        u.iter()
                            .map(|x| match x {
                                Upload::Sending { key: k, name } if *k == key => match &r {
                                    Ok(a) => Upload::Ready(a.clone()),
                                    Err(why) => Upload::Failed { key, name: name.clone(), why: why.clone() },
                                },
                                other => other.clone(),
                            })
                            .collect()
                    });
                });
            }
        });
    });

    let replying = {
        let s = s.clone();
        memo(move || {
            let r = ui.reply.get().get(&channel).copied()?;
            Some(s.message(channel, r).map(|m| s.peek(|st| st.display_name(m.author))).unwrap_or_else(|| "a message".into()))
        })
    };
    let typing = {
        let s = s.clone();
        memo(move || {
            let people = s.typing_in(channel);
            s.peek(|st| match people.as_slice() {
                [] => String::new(),
                [a] => format!("{} is typing…", st.display_name(*a)),
                [a, b] => format!("{} and {} are typing…", st.display_name(*a), st.display_name(*b)),
                _ => "Several people are typing…".to_string(),
            })
        })
    };

    ui! {
        view(style = Dock()) {
            if !picks.get().is_empty() {
                MentionPicks(picks = picks, chosen = chosen.read_only(), complete = complete.clone())
            }
            view(style = BoxShape()) {
                if let Some(name) = replying.get() {
                    view(style = Banner()) {
                        view(style = RowLabel()) {
                            Typography(content = format!("Replying to {name}"), kind = typography_kind::Caption, muted = true)
                        }
                        Action(icon = X, label = "Cancel reply".to_string(), size = idea_ui::IconButtonSize::Sm, on_click = cb(move || ui.reply.update(|m| { let mut m = m.clone(); m.remove(&channel); m })))
                    }
                }
                if !uploads.get().is_empty() {
                    view(style = Pending()) {
                        for u in uploads, key = u.key() {
                            PendingUpload(upload = u.clone(), uploads = uploads.write_only())
                        }
                    }
                }
                view(style = InputRow()) {
                    Action(icon = PAPERCLIP, label = "Attach files".to_string(), on_click = attach)
                    input
                    Action(icon = SEND_HORIZONTAL, label = "Send".to_string(), tone = tone::Primary, on_click = send)
                }
            }
            view(style = Hint()) {
                Typography(content = typing, kind = typography_kind::Caption, muted = true, lines = Some(1))
            }
        }
    }
}


/// The people matching what follows `@`, over the box.
///
/// Not an idea-ui `Menu`: a Menu lays a full-screen dismiss catcher over the
/// page and its rows take focus, while this list must leave the caret in the
/// text area as you type and pick with the arrow keys. Its surface is the
/// Menu panel's (`SelectStyles::menu`) and its rows are `MenuItem`s.
#[component]
fn MentionPicks(
    #[prop(reactive)] picks: Vec<(Id, String, String)>,
    #[prop(static, default = signal(0).read_only())] chosen: ReadSignal<usize>,
    #[prop(static, default = Rc::new(|_| {}) as Rc<dyn Fn(String)>)] complete: Rc<dyn Fn(String)>,
) -> Element {
    let list = memo(move || picks.get().into_iter().enumerate().collect::<Vec<_>>());
    ui! {
        view(style = PickerSlot()) {
            view(style = SelectStyles::menu()) {
                // The index is in the key: a kept row is not rebuilt, and its
                // highlight must follow the place the keys pick from.
                for (i, pick) in list, key = format!("{i}:{}", pick.2) {
                    MentionPick(user = pick.0, name = pick.1.clone(), handle = pick.2.clone(), index = i, chosen = chosen, complete = complete.clone())
                }
            }
        }
    }
}

#[component]
fn MentionPick(
    #[prop(static)] user: Id,
    #[prop(static)] name: String,
    #[prop(static)] handle: String,
    #[prop(static)] index: usize,
    #[prop(static, default = signal(0).read_only())] chosen: ReadSignal<usize>,
    #[prop(static, default = Rc::new(|_| {}) as Rc<dyn Fn(String)>)] complete: Rc<dyn Fn(String)>,
) -> Element {
    let pick = {
        let handle = handle.clone();
        cb(move || complete(handle.clone()))
    };
    ui! {
        MenuItem(
            label = name.clone(),
            on_select = pick,
            active = runtime_core::rx!(chosen.get() == index),
            leading = Some(ui! { PersonAvatar(user = user, size = AvatarSize::Xs) }),
            trailing = Some(ui! { Typography(content = format!("@{handle}"), kind = typography_kind::Caption, muted = true) }),
        )
    }
}

#[component]
fn PendingUpload(
    #[prop(static, default = Upload::Sending { key: 0, name: String::new() })] upload: Upload,
    #[prop(static, default = signal(Vec::new()).write_only())] uploads: WriteSignal<Vec<Upload>>,
) -> Element {
    let key = upload.key();
    let remove: Rc<dyn Fn()> = cb(move || uploads.update(|u| u.iter().filter(|x| x.key() != key).cloned().collect()));
    let (label, leading, tone): (String, Adornment, idea_ui::ToneRef) = match &upload {
        Upload::Sending { name, .. } => {
            (short_name(name), Adornment::element(|| ui! { Spinner(size = SpinnerSize::Small) }), tone::Neutral.into())
        }
        Upload::Ready(a) => (short_name(&a.name), Adornment::Icon(FILE), tone::Primary.into()),
        Upload::Failed { name, why, .. } => (format!("{} — {why}", short_name(name)), Adornment::Icon(FILE), tone::Danger.into()),
    };
    ui! {
        Tag(label = label, leading = leading, tone = tone, variant = variant::Soft, on_remove = Some(remove))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: a failed upload kept the spinner's key, so its row was
    /// reused untouched and spun forever.
    #[test]
    fn a_failed_upload_does_not_share_the_sending_key() {
        let sending = Upload::Sending { key: 3, name: "a.png".into() };
        let failed = Upload::Failed { key: 3, name: "a.png".into(), why: "too big".into() };
        assert_ne!(sending.key(), failed.key());
    }

    #[test]
    fn upload_keys_from_one_pick_are_distinct() {
        assert_ne!(next_id(), next_id());
    }
}
