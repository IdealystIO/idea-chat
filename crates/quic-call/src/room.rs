//! The call's room: everyone as a tile, laid out as a grid with an overflow
//! column.
//!
//! - **A person** is one tile: their camera when it is on, otherwise a card
//!   with their avatar — audio with no video of its own.
//! - **A screen share** is a tile of its own, first in the order, because it
//!   is usually what everyone is looking at.
//! - **Up to [`GRID_MAX`] tiles** share the grid, in as square an arrangement
//!   as the count allows; anyone past that goes in a narrow column beside it.
//! - **Clicking a tile focuses it**: it takes the whole main area and every
//!   other tile moves to the side column. Clicking it again goes back to the
//!   grid; so does the focused tile going away (its person leaving, its share
//!   ending), because a focus on a key that is no longer in the room is
//!   simply not applied.
//! - **Each remote tile has a menu**, from a button in its corner and anchored
//!   to it (Hearth's person-menu pattern): focus the tile, our volume on that
//!   person's voice or that screen's audio (0–200%, through `voice_dsp::taper`,
//!   so 100% is exactly as sent), and mute it for us. Muting keeps the volume,
//!   so unmuting brings them back where they were; a muted tile says so on its
//!   name. The menu stays open across a mute, its rows following.
//! - **Everyone's own mute shows** as a mic-off mark on their name — ours from
//!   the button, theirs as they announce it. All of it is ours alone — nobody else hears it or is told. The
//!   button sits outside the tile's press area, so opening the menu does not
//!   also focus the tile.
//!
//! - **Tiles are a keyed list**, by [`Tile::key`]: someone joining or leaving
//!   mounts or drops their tile alone, and everyone else's video plays on. A
//!   camera turning on or off rebuilds only that tile's picture; a mute or a
//!   name arriving repaints in place. Moving between the grid and the side
//!   column (a focus, or the grid filling up) mounts the tile afresh there.
//! - **Tiles fade in** whenever they mount: someone joins, a share starts, a
//!   focus moves them. The speaking ring and the hover outline ease rather
//!   than snap.
//!
//! The grid FITS the space it is given — every cell is an equal share of the
//! width AND the height — rather than sizing tiles by width and letting the
//! rows run past the window; video fills each cell (cameras cropped to it,
//! screens letterboxed in it). A wrapping row of percentage-sized slots rather
//! than idea-ui's `Grid`, because that divides width only (its rows size to
//! their content), and a call has to fit between its status line and its
//! control bar. The side column keeps 16:9 tiles and scrolls.
//!
//! Platform-free: the tiles' video players are built by the caller (they are
//! web-only) through [`Controls::player`], so the layout itself — and its
//! arithmetic — is testable natively.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use icons_lucide::{ELLIPSIS_VERTICAL, MAXIMIZE_2, MIC_OFF, MINIMIZE_2, SHIELD_ALERT, VOLUME_2, VOLUME_X};
use idea_ui::{
    tone, typography_kind, variant, AnchorTarget, Avatar, AvatarSize, ControlSize, ElementAlign, Icon, IconButton,
    IconButtonSize, IdeaThemeRef, Menu, MenuItem, MenuLabel, MenuSeparator, Slider, ToneRef, Tooltip, Typography,
};
use runtime_core::accessibility::Role;
use runtime_core::{
    component, handle, memo, pressable, rx, signal, stylesheet, ui, AlignItems, Cursor, Element, FlexDirection,
    FlexWrap, JustifyContent, Length, Overflow, Position, PressableHandle, Ref, Signal, StyleApplication, Transform,
};

/// The most a volume slider goes to: 200%, which `voice_dsp::taper` makes
/// 4× — `voice_dsp::MAX_GAIN`, +12 dB. Hearth's range too.
pub const VOLUME_MAX: f32 = 2.0;

/// One tile, as data: who or what it shows, and whether there is video. The
/// room keys its tiles by [`Tile::key`], which leaves `camera` out, so a
/// camera turning on changes the tile's picture and not the tile.
// Built by the web-only frame loop; the native build only sees the type.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq)]
pub enum Tile {
    /// Someone's screen share.
    Screen(u32),
    MyScreen,
    /// Us: whether our camera is on. Not whether we are muted — the tile
    /// shows that from the signal itself, so muting rebuilds nothing.
    Me { camera: bool },
    /// Someone else: whether their camera is on.
    Person { id: u32, camera: bool },
}

impl Tile {
    /// Stable across camera and mute changes — what focus, volumes and the
    /// list's reconciliation remember. "person:N" or "screen:N" for someone
    /// else: that person's voice, or their screen's audio.
    pub fn key(&self) -> String {
        match self {
            Tile::Screen(id) => format!("screen:{id}"),
            Tile::MyScreen => "screen:me".to_string(),
            Tile::Me { .. } => "me".to_string(),
            Tile::Person { id, .. } => format!("person:{id}"),
        }
    }

    /// The person, for the speaking ring and the avatar's colour. [`ME`] for us.
    pub fn id(&self) -> u32 {
        match *self {
            Tile::Screen(id) | Tile::Person { id, .. } => id,
            Tile::MyScreen | Tile::Me { .. } => ME,
        }
    }

    pub fn screen(&self) -> bool {
        matches!(self, Tile::Screen(_) | Tile::MyScreen)
    }

    /// Whether it plays video: a share always, a person while their camera is on.
    pub fn video(&self) -> bool {
        match *self {
            Tile::Screen(_) | Tile::MyScreen => true,
            Tile::Me { camera } | Tile::Person { camera, .. } => camera,
        }
    }

    /// Someone else's — which is what has a menu (focus, volume, mute), and
    /// what can fail to open with our end-to-end key.
    pub fn remote(&self) -> bool {
        matches!(self, Tile::Screen(_) | Tile::Person { .. })
    }

    /// What the tile says on its name pill, from everyone's names (by relay
    /// number) and ours.
    pub fn label(&self, names: &BTreeMap<u32, String>, me: &str) -> String {
        let name = |id: u32| names.get(&id).cloned().unwrap_or_else(|| format!("#{id}"));
        match *self {
            Tile::Screen(id) => format!("{}'s screen", name(id)),
            Tile::MyScreen => "Your screen".to_string(),
            Tile::Me { .. } if me.is_empty() => "You".to_string(),
            Tile::Me { .. } => format!("You ({me})"),
            Tile::Person { id, .. } => name(id),
        }
    }
}

/// Everything the room reads and writes.
#[derive(Clone)]
pub struct Controls {
    /// The tiles, in display order.
    pub tiles: Signal<Vec<Tile>>,
    /// Ids heard speaking now, [`ME`] for us.
    pub speaking: Signal<Vec<u32>>,
    /// The focused tile's key, if any.
    pub focus: Signal<Option<String>>,
    /// Slider positions by tile key (1.0 = 100%); a missing key is 100%.
    pub volumes: Signal<BTreeMap<String, f32>>,
    /// Tiles we have muted for ourselves, by key. Their volume is kept.
    pub silenced: Signal<BTreeSet<String>>,
    /// The tile whose menu is open.
    pub menu: Signal<Option<String>>,
    /// Everyone's name by relay number, and ours.
    pub names: Signal<BTreeMap<u32, String>>,
    pub me: Signal<String>,
    /// Whether our mic is muted, and who else has theirs off.
    pub muted: Signal<bool>,
    pub mic_off: Signal<BTreeSet<u32>>,
    /// Relay numbers whose media does not open with our end-to-end key.
    pub unreadable: Signal<BTreeSet<u32>>,
    /// Called with a tile key and the slider position to play it at: its
    /// volume, or 0 while it is muted.
    pub on_volume: Rc<dyn Fn(String, f32)>,
    /// A playing video for a tile whose [`Tile::video`] is on, or `None`
    /// (then it shows its avatar). Web-only players, so handed in.
    pub player: Rc<dyn Fn(&Tile) -> Option<Element>>,
}

/// The most tiles the grid holds before the rest go to the side column. Nine
/// is a 3×3 — past that, faces get too small to read.
pub const GRID_MAX: usize = 9;

/// Stands in for "me" in the speaking set, which is otherwise relay ids.
pub const ME: u32 = u32::MAX;

/// Which tiles go in the main area and which in the side column: the
/// focused one alone when it is present, else the first [`GRID_MAX`].
/// Returns indices into `keys`, in order.
pub fn arrange(keys: &[&str], focus: Option<&str>) -> (Vec<usize>, Vec<usize>) {
    match focus.and_then(|f| keys.iter().position(|k| *k == f)) {
        Some(i) => (vec![i], (0..keys.len()).filter(|&j| j != i).collect()),
        None => {
            let (grid, _) = split(keys.len());
            ((0..grid).collect(), (grid..keys.len()).collect())
        }
    }
}

/// How many tiles go in the grid, and in how many columns.
pub fn split(tiles: usize) -> (usize, u32) {
    let grid = tiles.min(GRID_MAX);
    let columns = match grid {
        0 | 1 => 1,
        2..=4 => 2,
        _ => 3,
    };
    (grid, columns)
}

/// The grid's shape for `count` tiles: columns and rows, each 1 to 3.
pub fn shape(count: usize) -> (u32, u32) {
    let (grid, columns) = split(count);
    let rows = (grid as u32).div_ceil(columns).max(1);
    (columns, rows)
}

/// The main area and the side column, as tiles, from all of them and the
/// focus.
fn placed(tiles: &[Tile], focus: Option<&str>) -> (Vec<Tile>, Vec<Tile>) {
    let keys: Vec<String> = tiles.iter().map(Tile::key).collect();
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    let (main, side) = arrange(&refs, focus);
    let pick = |at: Vec<usize>| at.into_iter().map(|i| tiles[i].clone()).collect();
    (pick(main), pick(side))
}

stylesheet! {
    pub RoomStyle<()> {
        base(_t) {
            flex_direction: FlexDirection::Row,
            flex_grow: 1.0,
            gap: 12.0,
            min_height: 0.0,
        }
    }
}

stylesheet! {
    /// The grid: a wrapping row of equal slots. Pulled out by half a gap on
    /// every side, because each tile sits half a gap inside its slot.
    pub Main<()> {
        base(_t) {
            flex_grow: 1.0,
            flex_basis: 0.0,
            min_width: 0.0,
            min_height: 0.0,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            margin_left: -HALF_GAP,
            margin_right: -HALF_GAP,
            margin_top: -HALF_GAP,
            margin_bottom: -HALF_GAP,
        }
    }
}

/// Half the space between grid tiles.
const HALF_GAP: f32 = 6.0;

stylesheet! {
    /// One grid cell: an equal share of the width and of the height, for the
    /// grid's shape. The tile inside is inset by half a gap.
    pub Slot<()> {
        base(_t) {
            position: Position::Relative,
        }
        variant columns {
            #[default]
            one(_t) { width: Length::pct(100.0) }
            two(_t) { width: Length::pct(50.0) }
            three(_t) { width: Length::pct(100.0 / 3.0) }
        }
        variant rows {
            #[default]
            one(_t) { height: Length::pct(100.0) }
            two(_t) { height: Length::pct(50.0) }
            three(_t) { height: Length::pct(100.0 / 3.0) }
        }
    }
}

fn count_variant(n: u32) -> &'static str {
    match n {
        0 | 1 => "one",
        2 => "two",
        _ => "three",
    }
}

stylesheet! {
    /// The overflow column: narrow, and scrolls when even it is full.
    pub Side<()> {
        base(_t) {
            width: 220.0,
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Column,
            gap: 8.0,
            max_height: Length::pct(100.0),
        }
    }
}

stylesheet! {
    /// A tile. The ring is the speaking indicator — a border rather than a
    /// glow, so it survives on every backend (Hearth's convention).
    pub Cell<IdeaThemeRef> {
        base(t) {
            position: Position::Relative,
            border_radius: t.radius.md(),
            border_width: 2.0,
            border_color: t.color.border(),
            background: t.color.surface_alt(),
            overflow: Overflow::Hidden,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
        }
        state hovered(t) {
            border_color: t.color.border_strong(),
        }
        variant speaking {
            #[default]
            off(_t) {}
            on(t) { border_color: t.intent.success.fg() }
        }
        // A new tile starts small and clear and eases to rest.
        variant shown {
            #[default]
            on(_t) {}
            off(_t) { opacity: 0.0, transform: vec![Transform::Scale(0.94)] }
        }
        // In the grid a tile fills its slot; in the side column it keeps a
        // 16:9 shape at the column's width.
        variant place {
            #[default]
            grid(_t) {
                position: Position::Absolute,
                left: HALF_GAP,
                top: HALF_GAP,
                right: HALF_GAP,
                bottom: HALF_GAP,
            }
            side(_t) { width: Length::pct(100.0), aspect_ratio: 16.0 / 9.0, flex_shrink: 0.0 }
        }
        transitions {
            border_color: 180ms EaseOut,
            opacity: 260ms EaseOut,
            transform: 260ms EaseOut,
        }
    }
}

stylesheet! {
    /// The press area: the whole tile under the corner button.
    pub Press<()> {
        base(_t) {
            position: Position::Absolute,
            left: 0.0,
            top: 0.0,
            width: Length::pct(100.0),
            height: Length::pct(100.0),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            cursor: Cursor::Pointer,
        }
    }
}

stylesheet! {
    pub Corner<()> {
        base(_t) {
            position: Position::Absolute,
            top: 6.0,
            right: 6.0,
        }
    }
}

stylesheet! {
    /// Where the menu region sits: nowhere, taking no space — the menu itself
    /// is portalled and anchored to the tile's corner button.
    pub Nowhere<()> {
        base(_t) {
            position: Position::Absolute,
            left: 0.0,
            top: 0.0,
        }
    }
}

stylesheet! {
    pub VolumeRow<()> {
        base(_t) {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            gap: 8.0,
            padding_left: 12.0,
            padding_right: 12.0,
            padding_top: 6.0,
            padding_bottom: 8.0,
        }
    }
}

stylesheet! {
    pub Name<IdeaThemeRef> {
        base(t) {
            position: Position::Absolute,
            left: 8.0,
            bottom: 8.0,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            gap: 4.0,
            padding_left: 8.0,
            padding_right: 8.0,
            padding_top: 2.0,
            padding_bottom: 2.0,
            border_radius: t.radius.sm(),
            background: t.color.surface(),
        }
    }
}

fn avatar_color(id: u32) -> ToneRef {
    match id % 5 {
        0 => tone::Primary.into(),
        1 => tone::Info.into(),
        2 => tone::Warning.into(),
        3 => tone::Success.into(),
        _ => tone::Danger.into(),
    }
}

fn initials(id: u32) -> String {
    if id == ME {
        "You".to_string()
    } else {
        id.to_string()
    }
}

/// Play `key` at `position`, or at nothing while `muted`. Given both rather
/// than reading them back, because `Signal::set` stages: a read straight
/// after a set still sees the old value.
fn apply(ctl: &Controls, key: &str, position: f32, muted: bool) {
    (ctl.on_volume)(key.to_string(), if muted { 0.0 } else { position });
}

/// One tile's menu, anchored to its corner button: focus, our volume on it,
/// and mute it for us.
#[component]
fn TileMenu(
    #[prop(static)] key: String,
    #[prop(static)] label: String,
    #[prop(required)] anchor: Ref<PressableHandle>,
    #[prop(required)] ctl: Controls,
) -> Element {
    let (volumes, menu, focus, silenced) = (ctl.volumes, ctl.menu, ctl.focus, ctl.silenced);
    let focused = focus.peek().as_deref() == Some(key.as_str());
    let (k_value, k_readout, k_change, k_focus, k_mute) = (key.clone(), key.clone(), key.clone(), key.clone(), key.clone());
    let (k_heading, k_icon, k_item) = (key.clone(), key.clone(), key);
    let on_change = {
        let ctl = ctl.clone();
        handle(move |position: f32| {
            // The signal first, so the slider tracks the drag; then the call.
            // While muted this changes nothing audible, and is still right:
            // it is the level they come back at.
            let mut all = volumes.get();
            all.insert(k_change.clone(), position);
            volumes.set(all);
            apply(&ctl, &k_change, position, silenced.peek().contains(&k_change));
        })
    };
    let on_focus = handle(move || {
        focus.set(if focused { None } else { Some(k_focus.clone()) });
        menu.set(None);
    });
    let on_mute = {
        let ctl = ctl.clone();
        handle(move || {
            let mut all = silenced.get();
            let now_muted = !all.remove(&k_mute);
            if now_muted {
                all.insert(k_mute.clone());
            }
            silenced.set(all);
            let position = volumes.peek().get(&k_mute).copied().unwrap_or(1.0);
            apply(&ctl, &k_mute, position, now_muted);
            // The menu stays open: its rows say the new state in place, and
            // the volume is right there to adjust.
        })
    };
    let dismiss = handle(move || menu.set(None));
    let focus_icon: Element = ui! { Icon(data = if focused { MINIMIZE_2 } else { MAXIMIZE_2 }, size = 15.0) };
    let mute_icon: Element = ui! {
        Icon(data = rx!(if silenced.get().contains(&k_icon) { VOLUME_2 } else { VOLUME_X }), size = 15.0)
    };
    ui! {
        Menu(
            target = Some(AnchorTarget::from(anchor)),
            on_dismiss = Some(dismiss),
            align = ElementAlign::End,
        ) {
            MenuLabel(text = label)
            MenuItem(
                label = if focused { "Back to the grid".to_string() } else { "Focus".to_string() },
                leading = Some(focus_icon),
                on_select = on_focus,
            )
            MenuSeparator()
            // Says which state this is in, because the slider alone cannot: 40%
            // and 40% behind a mute look the same, and only one makes a sound.
            MenuLabel(text = rx!(if silenced.get().contains(&k_heading) {
                "Muted for you — volume kept".to_string()
            } else {
                "Volume for you".to_string()
            }))
            view(style = || StyleApplication::new(VolumeRow::sheet())) {
                Slider(
                    value = rx!(volumes.get().get(&k_value).copied().unwrap_or(1.0)),
                    on_change = on_change,
                    min = 0.0,
                    max = VOLUME_MAX,
                    width = 132.0,
                    size = ControlSize::Sm,
                    leading_icon = Some(VOLUME_X),
                    trailing_icon = Some(VOLUME_2),
                )
                Typography(
                    content = rx!(format!("{:.0}%", volumes.get().get(&k_readout).copied().unwrap_or(1.0) * 100.0)),
                    kind = typography_kind::Caption,
                )
            }
            MenuItem(
                label = rx!(if silenced.get().contains(&k_item) {
                    "Unmute for me".to_string()
                } else {
                    "Mute for me".to_string()
                }),
                leading = Some(mute_icon),
                on_select = on_mute,
            )
        }
    }
}

/// A remote tile's corner button, and the menu it opens. Built per name, so
/// the button's accessible name follows a name arriving; the menu anchors to
/// the button built with it.
#[component]
fn TileCorner(#[prop(static)] name: String, #[prop(static)] key: String, #[prop(required)] ctl: Controls) -> Element {
    let menu = ctl.menu;
    let anchor: Ref<PressableHandle> = Ref::new();
    let open = {
        let key = key.clone();
        handle(move || menu.set(Some(key.clone())))
    };
    let (button_label, bind_to) = (Some(format!("Options for {name}")), Some(anchor.clone()));
    let open_key = key.clone();
    ui! {
        view(style = || StyleApplication::new(Corner::sheet())) {
            IconButton(
                icon = Some(ELLIPSIS_VERTICAL),
                tone = tone::Neutral,
                variant = variant::Soft,
                size = IconButtonSize::Sm,
                on_click = open,
                label = button_label,
                tooltip = Some("More".to_string()),
                bind_to = bind_to,
            )
        }
        // Only this region rebuilds when the menu opens or closes, so nobody's
        // video restarts for it.
        view(style = || StyleApplication::new(Nowhere::sheet())) {
            if menu.get().as_deref() == Some(open_key.as_str()) {
                TileMenu(key = key.clone(), label = name.clone(), anchor = anchor.clone(), ctl = ctl.clone())
            }
        }
    }
}

/// A tile's video, from the caller's player; its avatar if there is none yet.
#[component]
fn Picture(#[prop(required)] tile: Tile, #[prop(required)] player: Rc<dyn Fn(&Tile) -> Option<Element>>) -> Element {
    let id = tile.id();
    match player(&tile) {
        Some(video) => video,
        None => ui! { Avatar(initials = initials(id), tone = avatar_color(id), size = AvatarSize::Lg) },
    }
}

/// What a tile shows under its press area: the picture, and the name pill
/// with its marks. Every mark reads its signal live, so a mute or a name
/// repaints the pill and not the tile (whose video would restart).
#[component]
fn TileFace(
    #[prop(required)] tile: Tile,
    #[prop(required)] ctl: Controls,
    #[prop(required)] video: runtime_core::Memo<bool>,
    #[prop(required)] label: runtime_core::Memo<String>,
) -> Element {
    let id = tile.id();
    let (remote, is_me, is_person) = (tile.remote(), matches!(tile, Tile::Me { .. }), matches!(tile, Tile::Person { .. }));
    let (unreadable, muted, mic_off, silenced) = (ctl.unreadable, ctl.muted, ctl.mic_off, ctl.silenced);
    let key = tile.key();
    let player = ctl.player.clone();
    ui! {
        if video.get() {
            Picture(tile = tile.clone(), player = player.clone())
        } else {
            Avatar(initials = initials(id), tone = avatar_color(id), size = AvatarSize::Lg)
        }
        view(style = || StyleApplication::new(Name::sheet())) {
            if remote && unreadable.get().contains(&id) {
                Tooltip(text = "Cannot decrypt — they are not using this call's key".to_string()) {
                    view(a11y_role = Role::Image, a11y_label = "Cannot decrypt") {
                        Icon(data = SHIELD_ALERT, size = 14.0, tone = Some(tone::Warning.into()))
                    }
                }
            }
            if (is_me && muted.get()) || (is_person && mic_off.get().contains(&id)) {
                view(a11y_role = Role::Image, a11y_label = "Mic off") {
                    Icon(data = MIC_OFF, size = 14.0, tone = Some(tone::Danger.into()))
                }
            }
            if remote && silenced.get().contains(&key) {
                Icon(data = VOLUME_X, size = 14.0, tone = Some(tone::Danger.into()))
            }
            Typography(content = rx!(label.get()), kind = typography_kind::Caption)
        }
    }
}

/// One tile: its face under a press area (click to focus; click the focused
/// tile to go back to the grid) and, for someone else's, the corner button.
/// The button sits outside the press area, so opening the menu does not also
/// focus the tile.
#[component]
fn TileCell(#[prop(required)] tile: Tile, #[prop(required)] ctl: Controls, #[prop(static)] side: bool) -> Element {
    let (speaking, focus, tiles) = (ctl.speaking, ctl.focus, ctl.tiles);
    let id = tile.id();
    let key = tile.key();
    let remote = tile.remote();
    // A screen is not someone speaking; only people get the ring.
    let ringed = !tile.screen();
    // The list keeps this tile while its key stays, so what changes under the
    // key — a camera, a name — is read live from here.
    let video = {
        let key = key.clone();
        memo(move || tiles.get().iter().any(|t| t.key() == key && t.video()))
    };
    let label = {
        let (names, me, tile) = (ctl.names, ctl.me, tile.clone());
        memo(move || tile.label(&names.get(), &me.get()))
    };
    // Drawn clear, then shown a moment later, which its style eases to — the
    // delay lets the browser paint the start first.
    let shown = signal(false);
    runtime_core::after_ms_detached(30, move || {
        if shown.is_alive() {
            shown.set(true);
        }
    });
    let focus_key = key.clone();
    let face: Element = ui! { TileFace(tile = tile, ctl = ctl.clone(), video = video, label = label) };
    // No `pressable` tag in `ui!`, so the press area is built by hand.
    let press: Element = pressable(vec![face], move || {
        let again = focus.get().as_deref() == Some(focus_key.as_str());
        focus.set(if again { None } else { Some(focus_key.clone()) });
    })
    .with_style(|| StyleApplication::new(Press::sheet()))
    .into();
    ui! {
        view(style = move || {
            let on = ringed && speaking.get().contains(&id);
            StyleApplication::new(Cell::sheet())
                .with("speaking", if on { "on" } else { "off" })
                .with("place", if side { "side" } else { "grid" })
                .with("shown", if shown.get() { "on" } else { "off" })
        }) {
            press
            if remote {
                match label.get() {
                    name => { TileCorner(name = name, key = key.clone(), ctl = ctl.clone()) }
                }
            }
        }
    }
}

/// The overflow column, of whatever the grid does not hold.
#[component]
fn SideColumn(#[prop(required)] tiles: runtime_core::Memo<Vec<Tile>>, #[prop(required)] ctl: Controls) -> Element {
    ui! {
        scroll_view(style = || StyleApplication::new(Side::sheet())) {
            for tile in tiles, key = tile.key() {
                TileCell(tile = tile.clone(), ctl = ctl.clone(), side = true)
            }
        }
    }
}

/// The room: the grid (or the focused tile), and the side column when anything
/// is left over. Both are keyed lists, so a join or a leave touches only that
/// tile.
#[component]
pub fn Room(#[prop(required)] ctl: Controls) -> Element {
    let (tiles, focus) = (ctl.tiles, ctl.focus);
    let main = memo(move || placed(&tiles.get(), focus.get().as_deref()).0);
    let side = memo(move || placed(&tiles.get(), focus.get().as_deref()).1);
    let (grid_ctl, side_ctl) = (ctl.clone(), ctl);
    ui! {
        view(style = || StyleApplication::new(RoomStyle::sheet())) {
            view(style = || StyleApplication::new(Main::sheet())) {
                for tile in main, key = tile.key() {
                    view(style = move || {
                        let (columns, rows) = shape(main.get().len());
                        StyleApplication::new(Slot::sheet())
                            .with("columns", count_variant(columns))
                            .with("rows", count_variant(rows))
                    }) {
                        TileCell(tile = tile.clone(), ctl = grid_ctl.clone())
                    }
                }
            }
            if !side.get().is_empty() {
                SideColumn(tiles = side, ctl = side_ctl.clone())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_rooms_are_as_square_as_they_can_be() {
        assert_eq!(split(1), (1, 1));
        assert_eq!(split(2), (2, 2));
        assert_eq!(split(4), (4, 2));
        assert_eq!(split(5), (5, 3));
        assert_eq!(split(9), (9, 3));
    }

    #[test]
    fn past_the_grid_the_rest_go_to_the_side() {
        let (grid, columns) = split(14);
        assert_eq!((grid, columns), (GRID_MAX, 3));
        assert_eq!(14 - grid, 5, "five in the side column");
    }

    #[test]
    fn the_grid_shape_divides_both_ways() {
        assert_eq!(shape(0), (1, 1));
        assert_eq!(shape(1), (1, 1));
        assert_eq!(shape(3), (2, 2));
        assert_eq!(shape(5), (3, 2));
        assert_eq!(shape(14), (3, 3), "the grid stops at nine");
    }

    #[test]
    fn a_tile_keeps_its_key_across_its_camera() {
        assert_eq!(Tile::Person { id: 3, camera: false }.key(), Tile::Person { id: 3, camera: true }.key());
        assert_eq!(Tile::Me { camera: true }.key(), "me");
        assert_eq!(Tile::Screen(3).key(), "screen:3");
    }

    #[test]
    fn tiles_are_labelled_by_name_or_number() {
        let names: BTreeMap<u32, String> = [(3, "Ada".to_string())].into_iter().collect();
        assert_eq!(Tile::Person { id: 3, camera: false }.label(&names, ""), "Ada");
        assert_eq!(Tile::Person { id: 4, camera: false }.label(&names, ""), "#4");
        assert_eq!(Tile::Screen(3).label(&names, ""), "Ada's screen");
        assert_eq!(Tile::Me { camera: false }.label(&names, ""), "You");
        assert_eq!(Tile::Me { camera: false }.label(&names, "Bo"), "You (Bo)");
    }

    #[test]
    fn placing_follows_the_arrangement() {
        let tiles = vec![Tile::Me { camera: false }, Tile::Person { id: 1, camera: true }, Tile::Screen(1)];
        let (main, side) = placed(&tiles, Some("screen:1"));
        assert_eq!(main, vec![Tile::Screen(1)]);
        assert_eq!(side, vec![Tile::Me { camera: false }, Tile::Person { id: 1, camera: true }]);
    }

    #[test]
    fn an_empty_room_has_no_grid() {
        assert_eq!(split(0).0, 0);
    }

    #[test]
    fn a_focused_tile_takes_the_main_area_and_the_rest_go_aside() {
        let keys = ["screen:1", "me", "person:1", "person:3"];
        assert_eq!(arrange(&keys, Some("person:1")), (vec![2], vec![0, 1, 3]));
    }

    #[test]
    fn without_focus_it_is_the_grid() {
        let keys = ["me", "person:1"];
        assert_eq!(arrange(&keys, None), (vec![0, 1], vec![]));
    }

    #[test]
    fn a_focus_on_someone_who_left_falls_back_to_the_grid() {
        let keys = ["me", "person:1"];
        assert_eq!(arrange(&keys, Some("person:9")), (vec![0, 1], vec![]));
    }
}
