//! A video player and TV client: mpv draws the video into a native surface of its own, GPUI Kit
//! draws the controls under it and the library beside it, and SQLite keeps the library.

// A Windows app, not a console program: no terminal window opens with the player.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod controls;
mod db;
mod dialog;
mod library;
mod media;
mod mpv;
mod tv;
mod ui;
mod video;

use db::{Db, Item, Kind, Program, Source, SourceKind};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Escape, InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme, WindowExt};
use gpui_kit::{
    App, Bounds, Context, Entity, FocusHandle, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, ScrollEvent,
    Subscription, UniformListScrollHandle, Window, WindowBounds, WindowOptions, actions, div, point, prelude::*, px,
    size,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use video::Video;

actions!(
    player,
    [
        TogglePause, SeekBack, SeekForward, VolumeUp, VolumeDown, ToggleMute, ToggleFullscreen, Back, ToggleList,
        Next, Previous, FocusSearch
    ]
);

/// Height of the controls under the video, in logical pixels.
const CONTROLS: f32 = 84.;
/// Width of the navigation column while browsing.
const NAV: f32 = 256.;
/// Width of the list beside the video while watching.
const PANEL: f32 = 360.;
/// The setting for the playlist shown last, to show it again at the next start.
const PLAYLIST: &str = "playlist";
/// The seek bar's steps: a thousandth of the video each.
const SEEK_STEPS: f32 = 1000.;

/// What the library shows.
#[derive(Clone, PartialEq)]
enum View {
    /// A source's items of one kind, narrowed to a category, with its key and its name for the
    /// way back. A series or movie can be open: a series' episodes or a movie's page show.
    Source { id: i64, kind: Kind, category: Option<(String, String)>, open: Option<Item> },
    Favorites,
    Recent,
}

struct Player {
    video: Video,
    db: Db,
    sources: Vec<Source>,
    view: View,
    /// The source shown, or last shown before favorites or history.
    home: i64,
    /// The categories of the kind of item shown, as keys and names.
    categories: Vec<(String, String)>,
    rows: Vec<Item>,
    /// The open series' seasons, and the one shown, if not the first.
    seasons: Vec<i64>,
    season: Option<i64>,
    /// The item playing, as it was when it started.
    playing: Option<Item>,
    /// The address mpv played when last looked at, to notice when it moves on in its queue.
    path: String,
    /// Where to resume the item that just started, once mpv knows its length.
    resume: Option<f64>,
    /// The item that just started, whose added files and chosen tracks wait for mpv to know
    /// its tracks.
    restore: Option<i64>,
    /// When the playing item's position was last saved.
    saved: Instant,
    /// The item played last, still marked in the lists once it stops.
    last: Option<i64>,
    /// Whether the list shows beside the video while watching.
    list: bool,
    /// How many posters fit on a line of the grid, at the window's width.
    columns: usize,
    /// What the downloads running now are doing, and why the last one that failed failed.
    loading: Vec<String>,
    failed: Option<String>,
    /// The stream whose title was last looked at, so each is looked at once.
    titled: String,
    /// What's on now and next on each channel drawn, by source and channel, read as each is first
    /// drawn and kept until the guide changes or the minute turns.
    guide: RefCell<HashMap<(i64, String), Vec<Program>>>,
    /// What the window shows of mpv and the clock, besides the times: the window draws again when
    /// it changes. The times draw themselves.
    shown: (bool, bool, String, String, i64),
    position: Entity<ui::Text>,
    /// How far along what plays is, on its row.
    played: Entity<ui::Bar>,
    length: Entity<ui::Text>,
    search: Entity<InputState>,
    seek: Entity<SliderState>,
    volume: Entity<SliderState>,
    /// Whether the seek bar is being dragged, so playback doesn't move it meanwhile.
    seeking: bool,
    scroll: UniformListScrollHandle,
    categories_scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Player {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let video = video::open(window, cx);
        let db = Db::open();
        ui::apply_theme(&db.setting(dialog::THEME), window, cx);
        let sources = db.sources();
        // The playlist shown last time, or the first, if there's any.
        let last = db.setting(PLAYLIST).parse::<i64>().ok();
        let home = sources.iter().find(|source| Some(source.id) == last).or(sources.first());
        let (view, home) = (home.map_or(View::Favorites, source_view), home.map_or(0, |home| home.id));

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
            // The theme can follow the system's light or dark appearance.
            cx.observe_window_appearance(window, |this, window, cx| {
                ui::apply_theme(&this.db.setting(dialog::THEME), window, cx);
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
        // Every hour, download again the shown playlist's list or TV guide if it's out of date.
        cx.spawn(async move |this, cx| {
            while this.update(cx, |this, cx| this.refresh_stale(cx)).is_ok() {
                cx.background_executor().timer(Duration::from_secs(60 * 60)).await;
            }
        })
        .detach();
        media::start(window, cx);
        // mpv ends with the player, as its window closes, rather than run on as the app exits.
        // Nothing uses mpv after: what did belongs to the player.
        cx.on_release(|this, _| this.video.close()).detach();

        let mut player = Self {
            video,
            db,
            sources,
            home,
            view,
            categories: Vec::new(),
            rows: Vec::new(),
            seasons: Vec::new(),
            season: None,
            playing: None,
            path: String::new(),
            resume: None,
            restore: None,
            saved: Instant::now(),
            last: None,
            list: true,
            columns: 1,
            loading: Vec::new(),
            failed: None,
            titled: String::new(),
            guide: RefCell::default(),
            shown: Default::default(),
            position: cx.new(|_| ui::Text("".into())),
            played: cx.new(|_| ui::Bar(0.)),
            length: cx.new(|_| ui::Text("".into())),
            search,
            seek,
            volume,
            seeking: false,
            scroll: UniformListScrollHandle::new(),
            categories_scroll: UniformListScrollHandle::new(),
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

    /// Fills the list for the current view and search, and reads the open item again, since
    /// its details may have just arrived.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let query = db::normalize(self.search.read(cx).value().trim());
        self.sources = self.db.sources();
        if let View::Source { open: Some(item), .. } = &mut self.view
            && let Some(fresh) = self.db.item(item.id)
        {
            *item = fresh;
        }
        // Another playlist shown: it's kept for the next start, and brought up to date.
        if let View::Source { id, .. } = self.view
            && id != self.home
        {
            self.home = id;
            db::save(move |db| db.set_setting(PLAYLIST, &id.to_string()));
            self.refresh_stale(cx);
        }
        self.categories = match &self.view {
            View::Source { id, kind, .. } => self.db.categories(*id, *kind),
            View::Favorites | View::Recent => Vec::new(),
        };
        self.rows = match &self.view {
            View::Favorites => self.db.favorites(&query),
            View::Recent => self.db.recent(&query),
            // A movie's list is the movies it was opened from, to switch to another while one plays.
            View::Source { id, open: Some(series), .. } if series.kind == Kind::Series => {
                self.seasons = self.db.seasons(series.id);
                let season = self.season.or(self.seasons.first().copied()).unwrap_or_default();
                self.db.items(*id, Kind::Episode, None, Some((series.id, season)), &query)
            }
            View::Source { id, kind, category, .. } => {
                let category = category.as_ref().map(|(key, _)| key.as_str());
                self.db.items(*id, *kind, category, None, &query)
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
        self.show(View::Source { id: self.home, kind, category: None, open: None }, window, cx);
    }

    /// Shows a category of the kind shown, or all of them for `None`.
    fn show_category(&mut self, opened: Option<(String, String)>, window: &mut Window, cx: &mut Context<Self>) {
        if let View::Source { category, open, .. } = &mut self.view {
            (*category, *open) = (opened, None);
        }
        self.clear_search(window, cx);
    }

    /// Opens a series or a movie, or plays an item: whatever the row is.
    fn activate(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let item = self.rows[row].clone();
        // A movie picked beside the video plays at once; elsewhere it opens its page.
        match (item.kind, self.playing.is_some()) {
            (Kind::Series, _) | (Kind::Movie, false) => self.open(item, window, cx),
            (Kind::Live | Kind::Video | Kind::Episode | Kind::Movie, _) => self.play(row, cx),
        }
    }

    /// Opens a series, to list its episodes, or a movie's page. Providers give the episodes
    /// and the full details one at a time, so they're fetched now, while any stored show.
    fn open(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.source(item.source_id).clone();
        let category = match &self.view {
            View::Source { category, .. } => category.clone(),
            View::Favorites | View::Recent => None,
        };
        self.view = View::Source { id: source.id, kind: item.kind, category, open: Some(item.clone()) };
        self.season = None;
        self.clear_search(window, cx);
        let status = format!("Loading {}…", item.title);
        let job = async move {
            match item.kind {
                Kind::Series => {
                    let (details, episodes) = tv::series(&source, &item.key)?;
                    Ok(db::write(move |db| db.store_series(source.id, item.id, &details, &episodes)).await?)
                }
                _ => {
                    let details = tv::movie(&source, &item.key)?;
                    Ok(db::write(move |db| db.store_details(item.id, &details)).await?)
                }
            }
        };
        self.run(status, job, |_, _| {}, cx);
    }

    fn show_season(&mut self, season: i64, cx: &mut Context<Self>) {
        self.season = Some(season);
        self.reload(cx);
    }

    /// Goes back: out of fullscreen, from the video to the library, which stops it, or from a
    /// series or movie to the list it was opened from.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match (window.is_fullscreen(), self.playing.is_some()) {
            (true, _) => window.toggle_fullscreen(),
            (false, true) => self.close(window, cx),
            (false, false) => {
                if let View::Source { open: open @ Some(_), .. } = &mut self.view {
                    *open = None;
                    self.clear_search(window, cx);
                }
            }
        }
        cx.notify();
    }

    /// Plays the open movie.
    fn play_open(&mut self, cx: &mut Context<Self>) {
        if let View::Source { open: Some(item), .. } = &self.view {
            self.start(item.clone(), &[], cx);
        }
    }

    /// Plays the item in a row. Episodes and playlist videos queue the ones after them, so they
    /// play on in order. A movie becomes the one whose page shows once it stops.
    fn play(&mut self, row: usize, cx: &mut Context<Self>) {
        let item = self.rows[row].clone();
        let next = match (item.kind, &mut self.view) {
            (Kind::Episode | Kind::Video, _) => &self.rows[row + 1..],
            (Kind::Movie, View::Source { open, .. }) => {
                *open = Some(item.clone());
                &[]
            }
            (Kind::Live | Kind::Movie | Kind::Series, _) => &[],
        };
        self.start(item, &next.to_vec(), cx);
    }

    /// Plays an item, with others queued after it, and shows the video.
    fn start(&mut self, item: Item, next: &[Item], cx: &mut Context<Self>) {
        // Xtream channels play as MPEG-TS, or as HLS when chosen in the settings.
        let hls = item.kind == Kind::Live
            && self.source(item.source_id).kind == SourceKind::Xtream
            && self.db.setting(dialog::LIVE_FORMAT) == "hls";
        let url = match item.url.strip_suffix(".ts") {
            Some(stream) if hls => format!("{stream}.m3u8"),
            _ => item.url.clone(),
        };
        let mpv = &self.video.mpv;
        // The tracks chosen for it last time, or mpv's own choice.
        let [aid, sid] = self.db.tracks(item.id);
        mpv.command(&["set", "aid", &aid]);
        mpv.command(&["set", "sid", &sid]);
        mpv.command(&["loadfile", &url, "replace"]);
        for next in next {
            mpv.command(&["loadfile", &next.url, "append"]);
        }
        // Says what's on, as a TV does, which matters most in fullscreen, where nothing else does.
        mpv.command(&["show-text", &item.title, "2500"]);
        let id = item.id;
        db::save(move |db| db.watched(id));
        self.last = Some(item.id);
        // An Xtream channel's own short guide, asked by its stream, says what's on it more surely
        // and more freshly than the account's full TV guide does.
        let source = self.source(item.source_id).clone();
        if item.kind == Kind::Live && source.kind == SourceKind::Xtream && !item.epg_id.is_empty() {
            let (key, epg_id) = (item.key.clone(), item.epg_id.clone());
            let status = format!("Loading what's on {}…", item.title);
            let job = async move {
                let programs = tv::short_guide(&source, &key, &epg_id)?;
                Ok(db::write(move |db| db.store_channel_guide(source.id, &epg_id, &programs)).await?)
            };
            self.run(status, job, |this, cx| this.guide_changed(cx), cx);
        }
        self.playing = Some(item);
        cx.notify();
    }

    /// Stops playing, after saving where the video was so it resumes there, and goes back to
    /// the library.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_progress();
        self.video.mpv.command(&["stop"]);
        (self.playing, self.resume, self.restore) = (None, None, None);
        if window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        cx.notify();
    }

    /// Saves how far into the video playing it is, for videos that have an end.
    fn save_progress(&mut self) {
        let (position, duration) = (self.video.mpv.number("time-pos"), self.video.mpv.number("duration"));
        if let Some(item) = self.playing.as_ref().filter(|item| item.kind != Kind::Live && duration > 0.) {
            let id = item.id;
            db::save(move |db| db.save_progress(id, position, duration));
            self.saved = Instant::now();
        }
    }

    /// Plays the item `step` rows away from the one playing, so channels can be flipped through,
    /// or else the next or previous video in mpv's queue.
    fn zap(&mut self, step: isize, cx: &mut Context<Self>) {
        let playing = self.playing.as_ref().map(|item| item.id);
        let index = self.rows.iter().position(|item| Some(item.id) == playing);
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
        let volume = (self.video.mpv.number("volume") + change).clamp(0., 100.);
        self.video.mpv.command(&["set", "volume", &volume.to_string()]);
        self.video.mpv.command(&["show-text", &format!("Volume {volume:.0}%"), "1000"]);
    }

    fn toggle_mute(&self) {
        self.video.mpv.command(&["cycle", "mute"]);
        let text = if self.video.mpv.flag("mute") { "Muted" } else { "Sound on" };
        self.video.mpv.command(&["show-text", text, "1000"]);
    }

    fn toggle_list(&mut self, cx: &mut Context<Self>) {
        self.list = !self.list;
        cx.notify();
    }

    /// Plays a track, `property` being "aid" or "sid", and keeps the choice for what plays.
    fn pick_track(&mut self, property: &str, track: &str) {
        self.video.mpv.command(&["set", property, track]);
        if let Some(item) = &self.playing {
            let (id, property, track) = (item.id, property.to_string(), track.to_string());
            db::save(move |db| db.set_track(id, &property, &track));
        }
    }

    /// Adds a file to what plays as a track and plays it, `add` being "audio-add" or "sub-add"
    /// and `property` "aid" or "sid". The file and the choice are kept for what plays.
    fn add_track_file(&mut self, add: &str, property: &str, path: &str) {
        let mpv = &self.video.mpv;
        mpv.command(&[add, path, "select"]);
        if let Some(item) = &self.playing {
            let (id, add, path, property, track) =
                (item.id, add.to_string(), path.to_string(), property.to_string(), mpv.text(property));
            db::save(move |db| {
                db.add_track_file(id, &add, &path);
                db.set_track(id, &property, &track);
            });
        }
    }

    /// Adds the URL typed in the box to the playlist on screen. Elsewhere, Enter does nothing.
    fn add_video(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let playlist = self.current().filter(|source| source.kind == SourceKind::Playlist && !url.is_empty());
        let Some(playlist) = playlist else {
            return;
        };
        let id = playlist.id;
        self.video.mpv.command(&["loadfile", &url, "append-play"]);
        self.clear_search(window, cx);
        self.change(move |db| db.add_video(id, &url), cx);
    }

    /// Shows a source the add dialog just stored, and loads its TV guide.
    fn added(&mut self, id: i64, cx: &mut Context<Self>) {
        self.sources = self.db.sources();
        self.view = source_view(self.source(id));
        self.reload(cx);
        self.refresh_guide(id, cx);
    }

    /// Downloads again the shown playlist's list if it's a day old, or else its TV guide if
    /// that's half a day old, such as after the player was closed for a while.
    fn refresh_stale(&mut self, cx: &mut Context<Self>) {
        let shown = self.sources.iter().find(|source| source.id == self.home);
        let Some(source) = shown.filter(|source| source.kind != SourceKind::Playlist) else {
            return;
        };
        let (id, now) = (source.id, db::now());
        match (now - source.updated > 24 * 60 * 60, now - source.guide_updated > 12 * 60 * 60) {
            (true, _) => self.refresh(id, cx),
            (false, true) => self.refresh_guide(id, cx),
            (false, false) => {}
        }
    }

    /// Downloads a TV source again, then its TV guide.
    fn refresh(&mut self, id: i64, cx: &mut Context<Self>) {
        let source = self.source(id).clone();
        let status = format!("Loading {}…", source.name);
        let job = async move {
            let catalog = tv::catalog(&source)?;
            Ok(db::write(move |db| db.store_catalog(source.id, &catalog)).await?)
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
        let job = async move {
            let guide = tv::guide(&source.guide)?;
            Ok(db::write(move |db| db.store_guide(source.id, &guide)).await?)
        };
        self.run(status, job, |this, cx| this.guide_changed(cx), cx);
    }

    /// Asks, in a dialog, before removing a playlist and everything it has.
    fn confirm_remove(&self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let player = cx.weak_entity();
        let title = format!("Remove “{}”?", self.source(id).name);
        let message = "Its channels, favorites and history go with it.";
        let remove = move |cx: &mut App| {
            player.update(cx, |this, cx| this.remove_source(id, cx)).ok();
        };
        dialog::confirm(title, message, "Remove", remove, window, cx);
    }

    fn remove_source(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.home == id {
            self.view = self.sources.iter().find(|source| source.id != id).map_or(View::Favorites, source_view);
        }
        self.change(move |db| db.remove_source(id), cx);
    }

    fn toggle_favorite(&mut self, item_id: i64, cx: &mut Context<Self>) {
        self.change(move |db| db.toggle_favorite(item_id), cx);
    }

    fn remove_item(&mut self, item_id: i64, cx: &mut Context<Self>) {
        self.change(move |db| db.remove_item(item_id), cx);
    }

    /// Changes the library in the background, then shows the change.
    fn change(&mut self, change: impl FnOnce(&mut Db) + Send + 'static, cx: &mut Context<Self>) {
        let changed = db::write(change);
        cx.spawn(async move |this, cx| {
            changed.await;
            this.update(cx, |this, cx| this.reload(cx)).ok();
        })
        .detach();
    }

    /// Runs a download in the background, showing `status` while it runs. Downloads run side
    /// by side; what they store goes through the database's writer thread. Then it reloads the
    /// list and calls `then`, or shows why it failed. One already running isn't run again.
    fn run(
        &mut self,
        status: String,
        job: impl Future<Output = tv::Result<()>> + Send + 'static,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.loading.contains(&status) {
            return;
        }
        self.loading.push(status.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(job).await;
            this.update(cx, |this, cx| {
                this.loading.retain(|loading| *loading != status);
                this.reload(cx);
                match result {
                    Ok(()) => then(this, cx),
                    Err(error) => this.failed = Some(error.to_string()),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Follows playback: notices when mpv moves on to the next item in its queue, resumes an
    /// item where it was left and saves where it is, moves the seek bar and volume to where mpv
    /// is, and saves the title that a playlist video's stream reports.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mpv = self.video.mpv.clone();
        let path = mpv.text("path");
        if path != self.path {
            self.path = path.clone();
            if let Some(item) = self.db.item_by_url(&path) {
                let id = item.id;
                db::save(move |db| db.watched(id));
                self.resume = item.progress().map(|_| item.position);
                self.restore = Some(item.id);
                self.playing = Some(item);
            }
        }
        if let Some(resume) = self.resume.filter(|_| mpv.number("duration") > 0.) {
            mpv.command(&["seek", &resume.to_string(), "absolute"]);
            self.resume = None;
        }
        // Its files go back in, in the order they were added so they get the same track ids,
        // then the tracks chosen, which can be among them.
        if let Some(id) = self.restore.filter(|_| mpv.number("track-list/count") > 0.) {
            for (add, path) in self.db.track_files(id) {
                mpv.command(&[&add, &path, "auto"]);
            }
            let [aid, sid] = self.db.tracks(id);
            for (property, track) in [("aid", aid), ("sid", sid)].into_iter().filter(|(_, track)| track != "auto") {
                mpv.command(&["set", property, &track]);
            }
            self.restore = None;
        }
        if self.saved.elapsed() > Duration::from_secs(10) {
            self.save_progress();
        }

        let (percent, volume) = (mpv.number("percent-pos") as f32, mpv.number("volume") as f32);
        if !self.seeking {
            self.seek.update(cx, |seek, cx| seek.set_value(percent / 100. * SEEK_STEPS, window, cx));
        }
        self.volume.update(cx, |slider, cx| slider.set_value(volume, window, cx));
        for (text, time) in [(&self.position, "time-pos"), (&self.length, "duration")] {
            text.update(cx, |text, cx| {
                text.0 = ui::clock(mpv.number(time)).into();
                cx.notify();
            });
        }

        let played = self.playing.as_ref().and_then(|item| match item.kind {
            Kind::Live => self.progress(item),
            Kind::Video | Kind::Movie | Kind::Series | Kind::Episode => Some(f64::from(percent) / 100.),
        });
        self.played.update(cx, |bar, cx| {
            bar.0 = played.unwrap_or_default() as f32 * 100.;
            cx.notify();
        });

        let title = mpv.text("media-title");
        // The guide moves on with the minute, as what's on changes.
        let shown = (mpv.flag("pause"), mpv.flag("mute"), title.clone(), path.clone(), db::now() / 60);
        if shown != self.shown {
            self.shown = shown;
            self.guide_changed(cx);
        }
        // mpv names a stream by its file name until the stream reports a real title.
        if path != self.titled && title != mpv.text("filename") {
            // A video titled by its address takes that title, here too.
            if let Some(item) = self.playing.as_mut().filter(|item| item.title == item.url) {
                item.title = title.clone();
            }
            self.titled = path.clone();
            self.change(move |db| db.learn_title(&path, &title), cx);
        }
    }

    /// Forgets what's on each channel, to read it again, and draws the window again.
    fn guide_changed(&mut self, cx: &mut Context<Self>) {
        self.guide.get_mut().clear();
        cx.notify();
    }

    /// What's on a channel now and next, up to two programs.
    fn now_next(&self, item: &Item) -> Vec<Program> {
        let key = (item.source_id, item.epg_id.clone());
        let mut guide = self.guide.borrow_mut();
        guide.entry(key).or_insert_with(|| self.db.now_next(item.source_id, &item.epg_id)).clone()
    }

    /// How far along an item is: the program on now for a channel, or how much of a video was
    /// watched.
    fn progress(&self, item: &Item) -> Option<f64> {
        let now = db::now();
        match item.kind {
            Kind::Live => {
                let on_now = self.now_next(item).into_iter().find(|program| program.start <= now)?;
                Some((now - on_now.start) as f64 / (on_now.stop - on_now.start).max(1) as f64)
            }
            Kind::Video | Kind::Movie | Kind::Series | Kind::Episode => item.progress(),
        }
    }

    /// The line under an item's title: what's on now for a live channel, the address for a
    /// video, the year, genre and rating for a movie or series, and the time left for an episode.
    fn subtitle(&self, item: &Item) -> String {
        let now = db::now();
        match item.kind {
            Kind::Live => {
                let on_now = self.now_next(item).into_iter().find(|program| program.start <= now);
                on_now.map(|program| program.title).unwrap_or_default()
            }
            Kind::Video => item.url.clone(),
            Kind::Movie | Kind::Series => ui::meta(&item.details),
            Kind::Episode => item.progress().map(|_| ui::left(item)).unwrap_or_default(),
        }
    }
}

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Fullscreen is the video alone: mpv shows the time on it when the pointer moves.
        let fullscreen = window.is_fullscreen();
        // Something playing is something watched: leaving the video stops it.
        let watching = self.playing.is_some();
        let list = self.list && watching && !fullscreen;
        let viewport = window.viewport_size();
        let controls = px(if fullscreen { 0. } else { CONTROLS });
        // The video's native surface goes where its element is laid out below, or nowhere much
        // while nothing plays or a dialog is open, as it would cover the dialog.
        let area = match watching && !window.has_active_dialog(cx) {
            true => {
                let left = px(if list { PANEL } else { 0. });
                Bounds::new(point(left, px(0.)), size(viewport.width - left, viewport.height - controls))
            }
            false => Bounds::new(point(px(0.), px(0.)), size(px(1.), px(1.))),
        };
        self.video.resize(area, window.scale_factor());
        // Posters as wide as the grid's cells fit on each line of the main area.
        self.columns = library::columns(viewport.width - px(NAV));

        // The surface lets the pointer through to this element, under it.
        let video = div()
            .children(self.video.view.clone())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    // A click pauses or plays. A double click's first click did that, so its
                    // second undoes it as it goes fullscreen.
                    this.video.mpv.command(&["cycle", "pause"]);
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
        let body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .when(list, |body| body.child(self.panel(cx)))
            .when(!watching, |body| match self.sources.is_empty() {
                true => body.child(self.welcome(cx)),
                false => body.child(self.nav(cx)).child(self.browse(cx)),
            })
            .child(match watching {
                true => video.flex_1().h_full(),
                false => video.size_0(),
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
            .on_action(cx.listener(|this, _: &Back, window, cx| this.back(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleList, _, cx| this.toggle_list(cx)))
            .on_action(cx.listener(|this, _: &Next, _, cx| this.zap(1, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.zap(-1, cx)))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.list = true;
                this.search.update(cx, |search, cx| search.focus(window, cx));
                cx.notify();
            }))
            // Escape in the search box, once it has nothing left to close, goes back to the player.
            .on_action(cx.listener(|this, _: &Escape, window, cx| window.focus(&this.focus, cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(body)
            .when(!fullscreen && self.playing.is_some(), |player| player.child(self.controls(cx)))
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
    View::Source { id: source.id, kind: source.kind.kinds()[0], category: None, open: None }
}

fn main() {
    // The Windows build has no terminal: a crash leaves its reason in the data folder too.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        std::fs::write(db::folder().join("crash.txt"), info.to_string()).ok();
        report(info);
    }));
    #[cfg(windows)]
    mpv::unpack();
    let app = gpui_kit::application().with_assets(ui::Icons).with_http_client(Arc::new(ui::Http));
    app.run(|cx: &mut App| {
        gpui_kit::init(cx);
        ui::install_theme(cx);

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
            KeyBinding::new("escape", Back, player),
            KeyBinding::new("l", ToggleList, player),
            KeyBinding::new("n", Next, player),
            KeyBinding::new("p", Previous, player),
            KeyBinding::new("/", FocusSearch, player),
            KeyBinding::new("ctrl-f", FocusSearch, Some("Player")),
            KeyBinding::new("cmd-f", FocusSearch, Some("Player")),
        ]);
        cx.on_window_closed(|cx, _| cx.quit()).detach();

        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Player::new(window, cx))).detach();
        cx.activate(true);
    });
}
