//! What the player adds to GPUI Kit: the icons it uses beyond the kit's own, an HTTP client so
//! pictures on the web load, the theme setting, and text for times and details.

use futures::{FutureExt, channel::oneshot, future::BoxFuture};
use gpui_kit::assets::{Assets, icon_assets};
use gpui_kit::http_client::{AsyncBody, HttpClient, Request, Response, Url, http::HeaderValue};
use crate::db::{self, Details, Item};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{Theme, ThemeMode, ThemeRegistry};
use gpui_kit::{App, AssetSource, Context, IntoElement, Render, SharedString, Styled, Window};
use std::borrow::Cow;

/// Text that draws on its own, for what changes all the time, like the time, so that the rest
/// of the window isn't drawn again with it.
pub struct Text(pub SharedString);

impl Render for Text {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.clone()
    }
}

/// A progress bar that draws on its own, for what plays, which moves all the time.
pub struct Bar(pub f32);

impl Render for Bar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Progress::new("played").value(self.0).h_1()
    }
}

// Lucide icons the player uses beyond the ones GPUI Kit's components bring. Only these are
// embedded, not the whole catalog.
icon_assets!(Extra, [SkipBack, SkipForward, Volume2, VolumeX, Trash, Tv, ListVideo, Clock, Captions, Film, Clapperboard]);

/// The icons: the player's extras, then GPUI Kit's own.
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        match Extra.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        let mut paths = Assets.list(path)?;
        paths.extend(Extra.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// Fetches the pictures GPUI shows from the web, such as channel logos.
pub struct Http;

impl HttpClient for Http {
    fn send(&self, request: Request<AsyncBody>) -> BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        let url = request.uri().to_string();
        let (sender, receiver) = oneshot::channel();
        // ureq waits for the answer, so each request waits on a thread of its own.
        std::thread::spawn(move || sender.send(get(&url)));
        async move { receiver.await? }.boxed()
    }

    fn user_agent(&self) -> Option<&HeaderValue> {
        None
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }
}

fn get(url: &str) -> anyhow::Result<Response<AsyncBody>> {
    let body = ureq::get(url).call()?.body_mut().read_to_vec()?;
    Ok(Response::new(body.into()))
}

/// Seconds as a clock: minutes and seconds, with hours when there are any.
pub fn clock(seconds: f64) -> String {
    let seconds = seconds as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match hours {
        0 => format!("{minutes}:{seconds:02}"),
        hours => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

/// Installs the player's own light and dark themes, from `theme.json`: shadcn's zinc
/// neutrals, with violet as the primary color.
pub fn install_theme(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    registry.load_themes_from_str(include_str!("theme.json")).unwrap();
    let theme = |name: &str| registry.themes()[&SharedString::from(name)].clone();
    let (light, dark) = (theme("Player Light"), theme("Player Dark"));
    let theme = Theme::global_mut(cx);
    (theme.light_theme, theme.dark_theme) = (light, dark);
}

/// Applies the theme setting: "light", "dark", or empty to follow the system.
pub fn apply_theme(setting: &str, window: &mut Window, cx: &mut App) {
    match setting {
        "light" => Theme::change(ThemeMode::Light, Some(window), cx),
        "dark" => Theme::change(ThemeMode::Dark, Some(window), cx),
        _ => Theme::sync_system_appearance(Some(window), cx),
    }
}

/// A movie's or series' year, genre and rating, as in `2021 · Drama · ★ 7.4`.
pub fn meta(details: &Details) -> String {
    let rating = Some(&details.rating).filter(|rating| !rating.is_empty()).map(|rating| format!("★ {rating}"));
    let parts = [Some(details.year.clone()), Some(details.genre.clone()), rating];
    parts.into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// How much of a started item is left, as in `12 min left`.
pub fn left(item: &Item) -> String {
    format!("{} min left", ((item.duration - item.position) / 60.).ceil())
}

/// How long ago a time in seconds since 1970 was, as in `3 hours ago`, or `Never` for 0.
pub fn ago(time: i64) -> String {
    let minutes = (db::now() - time) / 60;
    match (time, minutes) {
        (0, _) => "Never".into(),
        (_, 0) => "Just now".into(),
        (_, 1..60) => format!("{minutes} min ago"),
        (_, 60..1440) => format!("{} h ago", minutes / 60),
        _ => format!("{} days ago", minutes / 1440),
    }
}
