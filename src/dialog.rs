//! Dialogs: adding a playlist, confirming a removal, settings, audio and subtitles, and a
//! playlist's info. Each is a window of its own, which each platform shows as a native modal
//! dialog over the player, since the video's native surface would cover anything drawn inside
//! the player's window.

use crate::db::{self, Db, Source, SourceKind};
use crate::mpv::Mpv;
use crate::{Player, tv, ui};
use gpui_kit::component::description_list::DescriptionList;
use gpui_kit::component::spinner::Spinner;
use std::sync::Arc;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::form::{Field, Form};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    App, Bounds, Context, Div, Entity, FontWeight, SharedString, Subscription, TitlebarOptions, WeakEntity, Window,
    WindowBounds, WindowKind, WindowOptions, div, prelude::*, px, size,
};

#[derive(Clone, Copy, PartialEq)]
enum Method {
    M3u,
    Xtream,
    Playlist,
}

impl Method {
    const ALL: [Self; 3] = [Self::M3u, Self::Xtream, Self::Playlist];

    fn label(self) -> &'static str {
        match self {
            Self::M3u => "M3U",
            Self::Xtream => "Xtream Codes",
            Self::Playlist => "Your own",
        }
    }

    fn help(self) -> &'static str {
        match self {
            Self::M3u => "The web address of an IPTV list. An Xtream panel's link is set up as Xtream Codes.",
            Self::Xtream => "The server address and login your IPTV provider gave you.",
            Self::Playlist => "An empty list of your own. Add videos by pasting their URLs in the search box.",
        }
    }
}

/// What adding is doing, or why it failed.
enum Notice {
    Info(SharedString),
    Error(SharedString),
}

pub struct AddDialog {
    player: WeakEntity<Player>,
    method: Method,
    name: Entity<InputState>,
    url: Entity<InputState>,
    server: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    notice: Option<Notice>,
    busy: bool,
    _subscriptions: Vec<Subscription>,
}

/// A dialog window's options: native modal, its title, and its width in logical pixels. Its
/// height follows its content, through `page`.
fn options(title: &'static str, width: f32, cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(width), px(200.)), cx))),
        titlebar: Some(TitlebarOptions { title: Some(title.into()), ..Default::default() }),
        kind: WindowKind::Dialog,
        is_resizable: false,
        ..Default::default()
    }
}

pub fn add(player: WeakEntity<Player>, cx: &mut App) {
    let options = options("Add playlist", 480., cx);
    gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| AddDialog::new(player, window, cx))).detach();
}

impl AddDialog {
    fn new(player: WeakEntity<Player>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let url = field("http://example.com/list.m3u", window, cx);
        let server = field("http://example.com:8080", window, cx);
        let (name, username) = (field("", window, cx), field("", window, cx));
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));

        // Enter in any box adds.
        let mut subscriptions: Vec<Subscription> = [&name, &url, &server, &username, &password]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.add(window, cx);
                    }
                })
            })
            .collect();
        // An Xtream panel's M3U link holds the account's login: set it up as Xtream instead.
        subscriptions.push(cx.subscribe_in(&url, window, |this, url, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                let text = url.read(cx).value();
                this.detect_xtream(&text, window, cx);
            }
        }));
        url.update(cx, |url, cx| url.focus(window, cx));

        Self {
            player,
            method: Method::M3u,
            name,
            url,
            server,
            username,
            password,
            notice: None,
            busy: false,
            _subscriptions: subscriptions,
        }
    }

    fn select(&mut self, method: Method, window: &mut Window, cx: &mut Context<Self>) {
        self.method = method;
        self.notice = None;
        let first = match method {
            Method::M3u => &self.url,
            Method::Xtream => &self.server,
            Method::Playlist => &self.name,
        };
        first.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn detect_xtream(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((server, username, password)) = tv::xtream_login(url) else {
            return;
        };
        self.server.update(cx, |input, cx| input.set_value(server.as_str(), window, cx));
        self.username.update(cx, |input, cx| input.set_value(username.as_str(), window, cx));
        self.password.update(cx, |input, cx| input.set_value(password.as_str(), window, cx));
        self.method = Method::Xtream;
        self.notice = Some(Notice::Info("That's an Xtream panel's link, so it's set up as Xtream Codes.".into()));
        cx.notify();
    }

    /// Adds the source the form describes, once its list downloads, so a wrong address or
    /// password shows here and the form can be fixed.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let [name, url, server, username, password] =
            [&self.name, &self.url, &self.server, &self.username, &self.password].map(text);
        let source = match self.method {
            Method::M3u => (!url.is_empty()).then(|| tv::m3u_source(&name, &url)),
            Method::Xtream => [&server, &username, &password]
                .iter()
                .all(|text| !text.is_empty())
                .then(|| tv::xtream_source(&name, &server, &username, &password)),
            Method::Playlist => (!name.is_empty())
                .then(|| Source::new(name, SourceKind::Playlist, String::new(), String::new(), String::new())),
        };
        let Some(source) = source else {
            self.notice = Some(Notice::Error("Fill in the fields first.".into()));
            cx.notify();
            return;
        };

        self.busy = true;
        self.notice = None;
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            // A playlist of the user's own has nothing to download.
            let catalog = (source.kind != SourceKind::Playlist).then(|| tv::catalog(&source)).transpose()?;
            let id = db::write(move |db| {
                let id = db.add_source(&source);
                catalog.map_or(Ok(()), |catalog| db.store_catalog(id, &catalog)).map(|()| id)
            })?;
            tv::Result::Ok(id)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(id) => {
                    this.player.update(cx, |player, cx| player.added(id, cx)).ok();
                    window.remove_window();
                }
                Err(error) => {
                    this.busy = false;
                    this.notice = Some(Notice::Error(format!("Couldn't load it: {error}").into()));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

impl Render for AddDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fields = match self.method {
            Method::M3u => vec![Field::new().label("Address").child(Input::new(&self.url))],
            Method::Xtream => vec![
                Field::new().label("Server").child(Input::new(&self.server)),
                Field::new().label("Username").child(Input::new(&self.username)),
                Field::new().label("Password").child(Input::new(&self.password).mask_toggle()),
            ],
            Method::Playlist => vec![],
        };
        let name = match self.method {
            Method::Playlist => "Name",
            Method::M3u | Method::Xtream => "Name (optional)",
        };
        let notice = self.notice.as_ref().map(|notice| match notice {
            Notice::Info(text) => Alert::info("notice", text.clone()),
            Notice::Error(text) => Alert::error("notice", text.clone()),
        });
        let selected = Method::ALL.iter().position(|method| *method == self.method).unwrap_or_default();

        let content = v_flex()
            .key_context("AddDialog")
            .on_action(cx.listener(|_, _: &Escape, window, _| window.remove_window()))
            .p_5()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Add playlist"))
                    .child(div().text_sm().text_color(cx.theme().muted_foreground).child(self.method.help())),
            )
            .child(
                TabBar::new("method")
                    .segmented()
                    .w_full()
                    .children(Method::ALL.map(|method| Tab::new().label(method.label())))
                    .selected_index(selected)
                    .on_click(cx.listener(|this, index: &usize, window, cx| this.select(Method::ALL[*index], window, cx))),
            )
            .child(Form::new().children(fields).child(Field::new().label(name).child(Input::new(&self.name))))
            .children(notice)
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("cancel").ghost().label("Cancel").on_click(|_, window, _| window.remove_window()))
                    .child(
                        Button::new("add")
                            .primary()
                            .label("Add playlist")
                            .loading(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    ),
            );
        page(content, cx)
    }
}

/// Asks before something that can't be undone, and runs `confirmed` if the answer is yes.
pub fn confirm(
    title: String,
    message: &'static str,
    action: &'static str,
    confirmed: impl FnOnce(&mut App) + 'static,
    cx: &mut App,
) {
    let options = options("Confirm", 420., cx);
    let confirm = Confirm { title: title.into(), message, action, confirmed: Some(Box::new(confirmed)) };
    gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| confirm)).detach();
}

struct Confirm {
    title: SharedString,
    message: &'static str,
    action: &'static str,
    confirmed: Option<Box<dyn FnOnce(&mut App)>>,
}

impl Render for Confirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = v_flex()
            .key_context("Confirm")
            .on_action(cx.listener(|_, _: &Escape, window, _| window.remove_window()))
            .p_5()
            .gap_2()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(self.title.clone()))
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(self.message))
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("cancel").ghost().label("Cancel").on_click(|_, window, _| window.remove_window()))
                    .child(Button::new("confirm").danger().label(self.action).on_click(cx.listener(
                        |this, _, window, cx| {
                            if let Some(confirmed) = this.confirmed.take() {
                                confirmed(cx);
                            }
                            window.remove_window();
                        },
                    ))),
            );
        page(content, cx)
    }
}

/// The setting for how Xtream channels play: empty for MPEG-TS, the default, or "hls".
pub const LIVE_FORMAT: &str = "live_format";
/// The setting for the theme: empty to follow the system, the default, or "light" or "dark".
pub const THEME: &str = "theme";

pub fn settings(cx: &mut App) {
    let options = options("Settings", 440., cx);
    gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Settings { db: Db::open() })).detach();
}

/// The player's settings. Each change is saved at once, and applies from the next channel.
struct Settings {
    db: Db,
}

impl Render for Settings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        const THEMES: [&str; 3] = ["", "light", "dark"];
        let theme = THEMES.iter().position(|theme| *theme == self.db.setting(THEME));
        let appearance = RadioGroup::horizontal("theme")
            .children(["System", "Light", "Dark"])
            .selected_index(theme)
            .on_change(cx.listener(|this, index: &usize, window, cx| {
                this.db.set_setting(THEME, THEMES[*index]);
                ui::apply_theme(THEMES[*index], window, cx);
                cx.notify();
            }));
        let hls = self.db.setting(LIVE_FORMAT) == "hls";
        let format = RadioGroup::vertical("live-format")
            .children(["MPEG-TS (recommended)", "HLS"])
            .selected_index(Some(usize::from(hls)))
            .on_change(cx.listener(|this, index: &usize, _, cx| {
                this.db.set_setting(LIVE_FORMAT, if *index == 1 { "hls" } else { "" });
                cx.notify();
            }));
        let content = v_flex()
            .key_context("Settings")
            .on_action(cx.listener(|_, _: &Escape, window, _| window.remove_window()))
            .p_5()
            .gap_4()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Settings"))
            .child(
                Form::new().child(Field::new().label("Appearance").child(appearance)).child(
                    Field::new()
                        .label("Live channels")
                        .description(
                            "How Xtream Codes channels play. MPEG-TS starts faster and is steadier; \
                             HLS helps where a provider blocks or cuts TS streams.",
                        )
                        .child(format),
                ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .child(Button::new("done").primary().label("Done").on_click(|_, window, _| window.remove_window())),
            );
        page(content, cx)
    }
}

pub fn tracks(mpv: Arc<Mpv>, cx: &mut App) {
    let options = options("Audio and subtitles", 420., cx);
    gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Tracks { mpv })).detach();
}

/// The playing video's audio tracks and subtitles, to pick from. A pick applies at once.
struct Tracks {
    mpv: Arc<Mpv>,
}

impl Tracks {
    /// The tracks of one type, "audio" or "sub", as mpv's ids and labels, and which is selected.
    fn list(&self, kind: &str) -> (Vec<String>, Vec<String>, Option<usize>) {
        let mpv = &self.mpv;
        let count = mpv.number("track-list/count") as usize;
        let tracks = (0..count).filter(|n| mpv.text(&format!("track-list/{n}/type")) == kind);
        let (mut ids, mut labels, mut selected) = (Vec::new(), Vec::new(), None);
        for n in tracks {
            let field = |name: &str| mpv.text(&format!("track-list/{n}/{name}"));
            let id = field("id");
            let named = [field("title"), field("lang")].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>();
            labels.push(match named.is_empty() {
                true => format!("Track {id}"),
                false => named.join(" · "),
            });
            if mpv.flag(&format!("track-list/{n}/selected")) {
                selected = Some(ids.len());
            }
            ids.push(id);
        }
        (ids, labels, selected)
    }
}

impl Render for Tracks {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (audio_ids, audio, audio_selected) = self.list("audio");
        let (mut subtitle_ids, mut subtitles, subtitle_selected) = self.list("sub");
        // Subtitles can be turned off: that's the first choice.
        subtitle_ids.insert(0, "no".into());
        subtitles.insert(0, "Off".into());
        let audio = RadioGroup::vertical("audio")
            .children(audio)
            .selected_index(audio_selected)
            .on_change(cx.listener(move |this, index: &usize, _, cx| {
                this.mpv.command(&["set", "aid", &audio_ids[*index]]);
                cx.notify();
            }));
        let subtitles = RadioGroup::vertical("subtitles")
            .children(subtitles)
            .selected_index(Some(subtitle_selected.map_or(0, |index| index + 1)))
            .on_change(cx.listener(move |this, index: &usize, _, cx| {
                this.mpv.command(&["set", "sid", &subtitle_ids[*index]]);
                cx.notify();
            }));
        let content = v_flex()
            .key_context("Tracks")
            .on_action(cx.listener(|_, _: &Escape, window, _| window.remove_window()))
            .p_5()
            .gap_4()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Audio and subtitles"))
            .child(
                Form::new()
                    .child(Field::new().label("Audio").child(audio))
                    .child(Field::new().label("Subtitles").child(subtitles)),
            )
            .child(
                h_flex()
                    .justify_end()
                    .child(Button::new("done").primary().label("Done").on_click(|_, window, _| window.remove_window())),
            );
        page(content, cx)
    }
}

pub fn info(source: Source, cx: &mut App) {
    let options = options("Playlist info", 440., cx);
    gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Info::new(source, window, cx))).detach();
}

/// A TV playlist's state: when it was last downloaded and, for an Xtream account, the account
/// as the provider reports it, fetched when the window opens.
struct Info {
    source: Source,
    account: Option<Result<Vec<(&'static str, String)>, String>>,
}

impl Info {
    fn new(source: Source, window: &mut Window, cx: &mut Context<Self>) -> Self {
        if source.kind == SourceKind::Xtream {
            let job = cx.background_executor().spawn({
                let source = source.clone();
                async move { tv::account(&source).map_err(|error| error.to_string()) }
            });
            cx.spawn_in(window, async move |this, cx| {
                let account = job.await;
                this.update(cx, |this, cx| {
                    this.account = Some(account);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        Self { source, account: None }
    }
}

impl Render for Info {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source = &self.source;
        let kind = match source.kind {
            SourceKind::Xtream => "Xtream Codes",
            SourceKind::M3u | SourceKind::Playlist => "M3U playlist",
        };
        let mut list = DescriptionList::new()
            .columns(1)
            .label_width(px(140.))
            .item("Type", kind, 1)
            .item("Updated", ui::ago(source.updated), 1)
            .item("TV guide updated", ui::ago(source.guide_updated), 1);
        if let Some(Ok(account)) = &self.account {
            list = account.iter().fold(list, |list, (label, value)| list.item(*label, value.clone(), 1));
        }
        let account = match (&self.account, source.kind) {
            (None, SourceKind::Xtream) => Some(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(Spinner::new())
                    .child("Asking the provider about the account…")
                    .into_any_element(),
            ),
            (Some(Err(error)), _) => Some(Alert::error("account", error.clone()).title("Couldn't reach the provider").into_any_element()),
            _ => None,
        };
        let content = v_flex()
            .key_context("Info")
            .on_action(cx.listener(|_, _: &Escape, window, _| window.remove_window()))
            .p_5()
            .gap_4()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(source.name.clone()))
            .child(list)
            .children(account)
            .child(
                h_flex()
                    .justify_end()
                    .child(Button::new("done").primary().label("Done").on_click(|_, window, _| window.remove_window())),
            );
        page(content, cx)
    }
}

/// A dialog's page: its content at the height it needs, with the window made that tall, so
/// nothing is cut off whatever the fields, messages and fonts.
fn page(content: Div, cx: &App) -> Div {
    div()
        .size_full()
        .bg(cx.theme().background)
        .text_color(cx.theme().foreground)
        .child(content)
        .on_children_prepainted(|bounds, window, cx| {
            let (height, viewport) = (bounds[0].size.height, window.viewport_size());
            if height.round() != viewport.height.round() {
                window.defer(cx, move |window, _| window.resize(size(viewport.width, height)));
            }
        })
}
