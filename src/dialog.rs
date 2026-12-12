//! Dialogs: adding a playlist, confirming a removal, settings, audio and subtitles, and a
//! playlist's info, as GPUI Kit dialogs over the player. The video hides while one is open,
//! since its native surface would cover it.

use crate::db::{self, Db, Source, SourceKind};
use crate::mpv::Mpv;
use crate::{Player, tv, ui};
use gpui_kit::component::description_list::DescriptionList;
use gpui_kit::component::spinner::Spinner;
use std::sync::Arc;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::form::{Field, Form};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::dialog::{Dialog, DialogClose, DialogFooter};
use gpui_kit::component::{ActiveTheme, WindowExt, h_flex, v_flex};
use gpui_kit::{AnyView, App, Context, Entity, SharedString, Subscription, WeakEntity, Window, div, prelude::*, px};
use std::rc::Rc;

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

/// Opens a dialog of a title and a view, closed by its Done button, Escape, or a click outside.
fn show(title: &'static str, view: impl Into<AnyView>, window: &mut Window, cx: &mut App) {
    let view = view.into();
    window.open_dialog(cx, move |dialog: Dialog, _, _| {
        dialog
            .title(title)
            .child(view.clone())
            .footer(DialogFooter::new().child(DialogClose::new().trigger(|button| button.primary().label("Done"))))
    });
}

pub fn add(player: WeakEntity<Player>, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| AddDialog::new(player, window, cx));
    window.open_dialog(cx, move |dialog: Dialog, _, cx| {
        let form = form.clone();
        let busy = form.read(cx).busy;
        dialog.title("Add playlist").child(form.clone()).footer(
            DialogFooter::new()
                .child(DialogClose::new().trigger(|button| button.ghost().label("Cancel")))
                .child(
                    Button::new("add")
                        .primary()
                        .label("Add playlist")
                        .loading(busy)
                        .on_click(move |_, window, cx| form.update(cx, |form, cx| form.add(window, cx))),
                ),
        )
    });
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
                    window.close_dialog(cx);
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

        v_flex()
            .gap_4()
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(self.method.help()))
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
    }
}

/// Asks before something that can't be undone, and runs `confirmed` if the answer is yes.
pub fn confirm(
    title: String,
    message: &'static str,
    action: &'static str,
    confirmed: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let confirmed = Rc::new(confirmed);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let confirmed = confirmed.clone();
        alert
            .title(title.clone())
            .description(message)
            .confirm()
            .ok_text(action)
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                confirmed(cx);
                true
            })
    });
}

/// The setting for how Xtream channels play: empty for MPEG-TS, the default, or "hls".
pub const LIVE_FORMAT: &str = "live_format";
/// The setting for the theme: empty to follow the system, the default, or "light" or "dark".
pub const THEME: &str = "theme";

pub fn settings(window: &mut Window, cx: &mut App) {
    let settings = cx.new(|_| Settings { db: Db::open() });
    show("Settings", settings, window, cx);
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
        Form::new().child(Field::new().label("Appearance").child(appearance)).child(
            Field::new()
                .label("Live channels")
                .description(
                    "How Xtream Codes channels play. MPEG-TS starts faster and is steadier; \
                     HLS helps where a provider blocks or cuts TS streams.",
                )
                .child(format),
        )
    }
}

pub fn tracks(mpv: Arc<Mpv>, window: &mut Window, cx: &mut App) {
    let tracks = cx.new(|_| Tracks { mpv });
    show("Audio and subtitles", tracks, window, cx);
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
        Form::new()
            .child(Field::new().label("Audio").child(audio))
            .child(Field::new().label("Subtitles").child(subtitles))
    }
}

pub fn info(source: Source, window: &mut Window, cx: &mut App) {
    let info = cx.new(|cx| Info::new(source, window, cx));
    show("Playlist info", info, window, cx);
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
        v_flex()
            .gap_4()
            .child(div().font_weight(gpui_kit::FontWeight::SEMIBOLD).child(source.name.clone()))
            .child(list)
            .children(account)
    }
}
