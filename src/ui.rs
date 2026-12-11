//! What the player adds to GPUI Kit: the icons it uses beyond the kit's own, an HTTP client so
//! pictures on the web load, and time formatting.

use futures::{FutureExt, channel::oneshot, future::BoxFuture};
use gpui_kit::assets::{Assets, icon_assets};
use gpui_kit::http_client::{AsyncBody, HttpClient, Request, Response, Url, http::HeaderValue};
use gpui_kit::{AssetSource, SharedString};
use std::borrow::Cow;

// Lucide icons the player uses beyond the ones GPUI Kit's components bring. Only these are
// embedded, not the whole catalog.
icon_assets!(Extra, [SkipBack, SkipForward, Volume2, VolumeX, Trash, Tv, ListVideo, Clock]);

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
