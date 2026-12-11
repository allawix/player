//! A video player and TV client: mpv draws the video into a native surface of its own, GPUI Kit
//! draws the controls under it and the library beside it, and SQLite keeps the library.

// A Windows app, not a console program: no terminal window opens with the player.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod controls;
mod db;
mod dialog;
mod mpv;
mod sidebar;
mod tv;
mod ui;
mod video;

use db::{Db, Item, Kind, Source, SourceKind};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Escape, InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme, Theme, ThemeMode};
use gpui_kit::{
    App, Bounds, Context, Entity, FocusHandle, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, ScrollEvent,
    Subscription, UniformListScrollHandle, Window, WindowBounds, WindowOptions, actions, div, prelude::*, px, size,
};
use std::sync::Arc;
use std::time::Duration;
use video::Video;

actions!(
    player,
    [
        TogglePause, SeekBack, SeekForward, VolumeUp, VolumeDown, ToggleMute, ToggleFullscreen, ExitFullscreen,
        ToggleSidebar, Next, Previous, FocusSearch
    ]
);

/// Height of the controls under the video, in logical pixels.
const CONTROLS: f32 = 84.;
/// Width of the library beside the video.
const SIDEBAR: f32 = 380.;
/// The seek bar's steps: a thousandth of the video each.
const SEEK_STEPS: f32 = 1000.;

/// What the library shows.
#[derive(Clone, PartialEq)]
enum View {
    /// A source's items of one kind, narrowed to a category, then to a series' episodes, each
    /// with its key or id and its name for the way back.
    Source { id: i64, kind: Kind, category: Option<(String, String)>, series: Option<(i64, String)> },
    Favorites,
    Recent,
}

enum Row {
    Category { key: String, name: String },
    Item(Item),
}

impl Row {
    fn item(&self) -> Option<&Item> {
        match self {
            Row::Item(item) => Some(item),
            Row::Category { .. } => None,
        }
    }
}

/// What a download is doing, or why it failed.
enum Status {
    Loading(String),
    Failed(String),
}

struct Player {
    video: Video,
    db: Db,
    sources: Vec<Source>,
    view: View,
    rows: Vec<Row>,
    /// The item playing, as it was when picked.
    playing: Option<Item>,
    /// Whether the library is shown beside the video.
    sidebar: bool,
    status: Option<Status>,
    /// The stream whose title was last looked at, so each is looked at once.
    titled: String,
    search: Entity<InputState>,
    seek: Entity<SliderState>,
    volume: Entity<SliderState>,
    /// Whether the seek bar is being dragged, so playback doesn't move it meanwhile.
    seeking: bool,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Player {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let video = video::open(window, cx);
        // mpv remembers where each video was left here, and resumes it from there.
        let watch_later = db::folder().join("watch_later");
        video.mpv.command(&["set", "watch-later-dir", &watch_later.to_string_lossy()]);

        let db = Db::open();
        let sources = load_sources(&db);
        let view = source_view(&sources[0]);

        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let seek = cx.new(|_| SliderState::new().min(0.).max(SEEK_STEPS));
        let volume = cx.new(|_| SliderState::new().min(0.).max(100.).default_value(100.));
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, search, event: &InputEvent, window, cx| match event {
                // The list follows what's typed in the box.
                InputEvent::Change => this.reload(cx),
                InputEvent::PressEnter { .. } => {
                    let url = search.read(cx).value().trim().to_string();
                    this.add_video(url, window, cx);
                }
                _ => {}
            }),
            cx.subscribe(&seek, |this, _, event: &SliderEvent, _| match event {
                SliderEvent::Change(_) => this.seeking = true,
                SliderEvent::Release(value) => {
                    this.seeking = false;
                    let percent = value.start() / SEEK_STEPS * 100.;
                    this.video.mpv.command(&["seek", &percent.to_string(), "absolute-percent"]);
                }
            }),
            cx.subscribe(&volume, |this, _, event: &SliderEvent, _| {
                let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
                this.video.mpv.command(&["set", "volume", &value.start().to_string()]);
            }),
        ];

        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        // Several times a second, follow playback.
        cx.spawn_in(window, async move |this, cx| {
            while this.update_in(cx, |this, window, cx| this.sync(window, cx)).is_ok() {
                cx.background_executor().timer(Duration::from_millis(250)).await;
            }
        })
        .detach();

        let mut player = Self {
            video,
            db,
            sources,
            view,
            rows: Vec::new(),
            playing: None,
            sidebar: true,
            status: None,
            titled: String::new(),
            search,
            seek,
            volume,
            seeking: false,
            scroll: UniformListScrollHandle::new(),
            focus,
            _subscriptions: subscriptions,
        };
        player.reload(cx);
        player
    }

    fn source(&self, id: i64) -> &Source {
        self.sources.iter().find(|source| source.id == id).unwrap()
    }

    /// The source the library shows, unless it shows favorites or history.
    fn current(&self) -> Option<&Source> {
        let View::Source { id, .. } = self.view else {
            return None;
        };
        Some(self.source(id))
    }

    /// Fills the list for the current view and search.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let query = db::normalize(self.search.read(cx).value().trim());
        let rows = |items: Vec<Item>| -> Vec<Row> { items.into_iter().map(Row::Item).collect() };
        self.rows = match &self.view {
            View::Favorites => rows(self.db.favorites(&query)),
            View::Recent => rows(self.db.recent(&query)),
            // A TV source opens on its categories, unless something is searched for.
            View::Source { id, kind, category: None, series: None } if kind.has_categories() && query.is_empty() => {
                let categories = self.db.categories(*id, *kind);
                categories.into_iter().map(|(key, name)| Row::Category { key, name }).collect()
            }
            View::Source { id, kind, category, series } => {
                let category = category.as_ref().map(|(key, _)| key.as_str());
                rows(self.db.items(*id, *kind, category, series.as_ref().map(|(id, _)| *id), &query))
            }
        };
        cx.notify();
    }

    /// Empties the search box, which reloads the list.
    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |search, cx| search.set_value("", window, cx));
        self.reload(cx);
    }

    fn show(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        self.view = view;
        self.clear_search(window, cx);
    }

    fn open_kind(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        if let View::Source { id, .. } = self.view {
            self.show(View::Source { id, kind, category: None, series: None }, window, cx);
        }
    }

    /// Opens a category, or a series, or plays an item: whatever the row is.
    fn activate(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        match &self.rows[row] {
            Row::Category { key, name } => {
                let opened = Some((key.clone(), name.clone()));
                if let View::Source { category, .. } = &mut self.view {
                    *category = opened;
                }
                self.clear_search(window, cx);
            }
            Row::Item(item) if item.kind == Kind::Series => {
                let series = item.clone();
                self.open_series(series, window, cx);
            }
            Row::Item(_) => self.play(row, cx),
        }
    }

    /// Lists a series' episodes. Providers list them one series at a time, so they're fetched
    /// now, while any stored from before show.
    fn open_series(&mut self, series: Item, window: &mut Window, cx: &mut Context<Self>) {
        if let View::Source { series: open, .. } = &mut self.view {
            *open = Some((series.id, series.title.clone()));
        }
        self.clear_search(window, cx);
        let source = self.source(series.source_id).clone();
        let status = format!("Loading the episodes of {}…", series.title);
        let job = move |db: &mut Db| {
            db.store_episodes(source.id, series.id, &tv::episodes(&source, &series.key)?);
            Ok(())
        };
        self.run(status, job, |_, _| {}, cx);
    }

    /// Goes up from a series to its category, or from a category to the categories.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let View::Source { category, series, .. } = &mut self.view
            && series.take().is_none()
        {
            *category = None;
        }
        self.clear_search(window, cx);
    }

    /// Plays the item in a row. Episodes and playlist videos queue the ones after them, so they
    /// play on in order.
    fn play(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(item) = self.rows[row].item().cloned() else {
            return;
        };
        // Xtream channels play as MPEG-TS, or as HLS when chosen in the settings.
        let hls = item.kind == Kind::Live
            && self.source(item.source_id).kind == SourceKind::Xtream
            && self.db.setting(dialog::LIVE_FORMAT) == "hls";
        let url = match item.url.strip_suffix(".ts") {
            Some(stream) if hls => format!("{stream}.m3u8"),
            _ => item.url.clone(),
        };
        let mpv = &self.video.mpv;
        mpv.command(&["write-watch-later-config"]);
        mpv.command(&["loadfile", &url, "replace"]);
        if matches!(item.kind, Kind::Episode | Kind::Video) {
            for next in self.rows[row + 1..].iter().filter_map(Row::item) {
                mpv.command(&["loadfile", &next.url, "append"]);
            }
        }
        // Says what's on, as a TV does, which matters most in fullscreen, where nothing else does.
        mpv.command(&["show-text", &item.title, "2500"]);
        self.db.watched(item.id);
        self.playing = Some(item);
        cx.notify();
    }

    /// Plays the item `step` rows away from the one playing, so channels can be flipped through,
    /// or else the next or previous video in mpv's queue.
    fn zap(&mut self, step: isize, cx: &mut Context<Self>) {
        let playing = self.playing.as_ref().map(|item| item.id);
        let index = self.rows.iter().position(|row| row.item().is_some_and(|item| Some(item.id) == playing));
        let target = index.and_then(|index| index.checked_add_signed(step)).filter(|&index| index < self.rows.len());
        match target {
            Some(index) => self.play(index, cx),
            None => self.video.mpv.command(&[if step > 0 { "playlist-next" } else { "playlist-prev" }]),
        }
    }

    fn seek_by(&self, seconds: &str) {
        self.video.mpv.command(&["seek", seconds]);
        self.video.mpv.command(&["show-progress"]);
    }

    /// Changes the volume, from 0 to 100, and shows it on the video.
    fn change_volume(&self, change: f64) {
        let volume = (self.video.mpv.number(c"volume") + change).clamp(0., 100.);
        self.video.mpv.command(&["set", "volume", &volume.to_string()]);
        self.video.mpv.command(&["show-text", &format!("Volume {volume:.0}%"), "1000"]);
    }

    fn toggle_mute(&self) {
        self.video.mpv.command(&["cycle", "mute"]);
        let text = if self.video.mpv.flag(c"mute") { "Muted" } else { "Sound on" };
        self.video.mpv.command(&["show-text", text, "1000"]);
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar = !self.sidebar;
        cx.notify();
    }

    /// Adds the URL typed in the box to the playlist on screen. Elsewhere, Enter does nothing.
    fn add_video(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let playlist = self.current().filter(|source| source.kind == SourceKind::Playlist && !url.is_empty());
        let Some(playlist) = playlist else {
            return;
        };
        self.db.add_video(playlist.id, &url);
        self.video.mpv.command(&["loadfile", &url, "append-play"]);
        self.clear_search(window, cx);
    }

    /// Shows a source the add dialog just stored, and loads its TV guide.
    fn added(&mut self, id: i64, cx: &mut Context<Self>) {
        self.sources = load_sources(&self.db);
        self.view = source_view(self.source(id));
        self.reload(cx);
        self.refresh_guide(id, cx);
    }

    /// Downloads a TV source again, then its TV guide.
    fn refresh(&mut self, id: i64, cx: &mut Context<Self>) {
        let source = self.source(id).clone();
        let status = format!("Loading {}…", source.name);
        let job = move |db: &mut Db| {
            db.store_catalog(source.id, &tv::catalog(&source)?);
            Ok(())
        };
        self.run(status, job, move |this, cx| this.refresh_guide(id, cx), cx);
    }

    /// Downloads a source's TV guide. It comes after the channels, so they show while it loads.
    fn refresh_guide(&mut self, id: i64, cx: &mut Context<Self>) {
        let source = self.source(id).clone();
        if source.guide.is_empty() {
            return;
        }
        let status = format!("Loading the TV guide of {}…", source.name);
        let job = move |db: &mut Db| {
            db.store_guide(source.id, &tv::guide(&source.guide)?);
            Ok(())
        };
        self.run(status, job, |_, _| {}, cx);
    }

    /// Asks, in a dialog, before removing a playlist and everything it has.
    fn confirm_remove(&self, id: i64, cx: &mut Context<Self>) {
        let player = cx.weak_entity();
        let title = format!("Remove “{}”?", self.source(id).name);
        let message = "Its channels, favorites and history go with it.";
        let remove = move |cx: &mut App| {
            player.update(cx, |this, cx| this.remove_source(id, cx)).ok();
        };
        dialog::confirm(title, message, "Remove", remove, cx);
    }

    fn remove_source(&mut self, id: i64, cx: &mut Context<Self>) {
        self.db.remove_source(id);
        self.sources = load_sources(&self.db);
        if matches!(self.view, View::Source { id: shown, .. } if shown == id) {
            self.view = source_view(&self.sources[0]);
        }
        self.reload(cx);
    }

    fn toggle_favorite(&mut self, item_id: i64, cx: &mut Context<Self>) {
        self.db.toggle_favorite(item_id);
        self.reload(cx);
    }

    fn remove_item(&mut self, item_id: i64, cx: &mut Context<Self>) {
        self.db.remove_item(item_id);
        self.reload(cx);
    }

    /// Runs a download in the background, on a database connection of its own, showing
    /// `status` meanwhile. Then it reloads the list and calls `then`, or shows why it failed.
    fn run(
        &mut self,
        status: String,
        job: impl FnOnce(&mut Db) -> tv::Result<()> + Send + 'static,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.status = Some(Status::Loading(status));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { job(&mut Db::open()) }).await;
            this.update(cx, |this, cx| {
                this.sources = load_sources(&this.db);
                match result {
                    Ok(()) => {
                        this.status = None;
                        this.reload(cx);
                        then(this, cx);
                    }
                    Err(error) => {
                        this.status = Some(Status::Failed(error.to_string()));
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Follows playback: moves the seek bar and volume to where mpv is, and saves the title
    /// that a playlist video's stream reports.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let mpv = &self.video.mpv;
        let (percent, volume) = (mpv.number(c"percent-pos") as f32, mpv.number(c"volume") as f32);
        if !self.seeking {
            self.seek.update(cx, |seek, cx| seek.set_value(percent / 100. * SEEK_STEPS, window, cx));
        }
        self.volume.update(cx, |slider, cx| slider.set_value(volume, window, cx));

        let path = mpv.text(c"path");
        let title = mpv.text(c"media-title");
        // mpv names a stream by its file name until the stream reports a real title.
        if path != self.titled && title != mpv.text(c"filename") {
            self.db.learn_title(&path, &title);
            self.titled = path;
            self.reload(cx);
        }
    }

    /// The line under an item's title: what's on now for a live channel, the address for a video.
    fn subtitle(&self, item: &Item) -> String {
        match item.kind {
            Kind::Live => self.db.on_now(item.source_id, &item.epg_id).unwrap_or_default(),
            Kind::Video => item.url.clone(),
            Kind::Movie | Kind::Series | Kind::Episode => String::new(),
        }
    }
}

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Fullscreen is the video alone: mpv shows the time on it when the pointer moves.
        let fullscreen = window.is_fullscreen();
        let sidebar = self.sidebar && !fullscreen;
        let viewport = window.viewport_size();
        // The library is on the left, so the video starts right of it.
        let left = px(if sidebar { SIDEBAR } else { 0. });
        let height = viewport.height - px(if fullscreen { 0. } else { CONTROLS });
        self.video.resize(left, size(viewport.width - left, height), window.scale_factor());

        // The video's native surface lets the pointer through to this element, under it.
        let video = div()
            .flex_1()
            .h_full()
            .children(self.video.view.clone())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if event.click_count == 2 {
                        window.toggle_fullscreen();
                    }
                }),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, _| {
                this.change_volume(f64::from(event.delta.pixel_delta(px(20.)).y / px(4.)));
            }))
            .when(fullscreen, |video| {
                video.on_mouse_move(
                    cx.listener(|this, _: &MouseMoveEvent, _, _| this.video.mpv.command(&["show-progress"])),
                )
            });

        div()
            .key_context("Player")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &TogglePause, _, _| this.video.mpv.command(&["cycle", "pause"])))
            .on_action(cx.listener(|this, _: &SeekBack, _, _| this.seek_by("-10")))
            .on_action(cx.listener(|this, _: &SeekForward, _, _| this.seek_by("10")))
            .on_action(cx.listener(|this, _: &VolumeUp, _, _| this.change_volume(5.)))
            .on_action(cx.listener(|this, _: &VolumeDown, _, _| this.change_volume(-5.)))
            .on_action(cx.listener(|this, _: &ToggleMute, _, _| this.toggle_mute()))
            .on_action(cx.listener(|_, _: &ToggleFullscreen, window, _| window.toggle_fullscreen()))
            .on_action(cx.listener(|_, _: &ExitFullscreen, window, _| {
                if window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &Next, _, cx| this.zap(1, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.zap(-1, cx)))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.sidebar = true;
                this.search.update(cx, |search, cx| search.focus(window, cx));
                cx.notify();
            }))
            // Escape in the search box, once it has nothing left to close, goes back to the video.
            .on_action(cx.listener(|this, _: &Escape, window, cx| window.focus(&this.focus, cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(gpui_kit::black())
            .text_color(cx.theme().foreground)
            .child(div().flex_1().min_h_0().flex().when(sidebar, |row| row.child(self.sidebar(cx))).child(video))
            .when(!fullscreen, |player| player.child(self.controls(cx)))
    }
}

fn source_icon(kind: SourceKind) -> IconName {
    match kind {
        SourceKind::Playlist => IconName::ListVideo,
        SourceKind::M3u | SourceKind::Xtream => IconName::Tv,
    }
}

/// The view a source opens on: its first kind of item, at the top.
fn source_view(source: &Source) -> View {
    View::Source { id: source.id, kind: source.kind.kinds()[0], category: None, series: None }
}

/// The stored sources, making an empty playlist first if there are none, so there's always one.
fn load_sources(db: &Db) -> Vec<Source> {
    let sources = db.sources();
    if !sources.is_empty() {
        return sources;
    }
    db.add_source(&Source::new("Playlist".into(), SourceKind::Playlist, String::new(), String::new(), String::new()));
    db.sources()
}

fn main() {
    #[cfg(windows)]
    mpv::unpack();
    let app = gpui_kit::application().with_assets(ui::Icons).with_http_client(Arc::new(ui::Http));
    app.run(|cx: &mut App| {
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);

        // Playback keys work everywhere except while typing in a text box.
        let player = Some("Player && !Input");
        cx.bind_keys([
            KeyBinding::new("space", TogglePause, player),
            KeyBinding::new("left", SeekBack, player),
            KeyBinding::new("right", SeekForward, player),
            KeyBinding::new("up", VolumeUp, player),
            KeyBinding::new("down", VolumeDown, player),
            KeyBinding::new("m", ToggleMute, player),
            KeyBinding::new("f", ToggleFullscreen, player),
            KeyBinding::new("escape", ExitFullscreen, player),
            KeyBinding::new("l", ToggleSidebar, player),
            KeyBinding::new("n", Next, player),
            KeyBinding::new("p", Previous, player),
            KeyBinding::new("/", FocusSearch, player),
            KeyBinding::new("ctrl-f", FocusSearch, Some("Player")),
            KeyBinding::new("cmd-f", FocusSearch, Some("Player")),
            KeyBinding::new("escape", Escape, Some("AddDialog")),
            KeyBinding::new("escape", Escape, Some("Confirm")),
            KeyBinding::new("escape", Escape, Some("Settings")),
        ]);
        // Closing the player quits, but closing a dialog over it doesn't.
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(960. + SIDEBAR), px(540. + CONTROLS)), cx);
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Player::new(window, cx))).detach();
        cx.activate(true);
    });
}
