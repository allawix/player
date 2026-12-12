//! The system's media controls: what the desktop shows of what plays, and its media keys and
//! applets, which play, pause, switch, stop and seek it. Each system has its own: MPRIS on
//! Linux, the System Media Transport Controls on Windows, Now Playing on macOS.

use crate::Player;
use crate::db::Kind;
use futures::StreamExt;
use futures::channel::mpsc;
use gpui_kit::{Context, Window};
use std::time::Duration;

#[cfg_attr(target_os = "linux", path = "media/mpris.rs")]
#[cfg_attr(target_os = "windows", path = "media/windows.rs")]
#[cfg_attr(target_os = "macos", path = "media/macos.rs")]
mod system;

/// What the system asks of the player. Times are in seconds.
#[derive(Clone, Copy)]
#[allow(dead_code, reason = "each system asks only some of these")]
enum Command {
    Toggle,
    Play,
    Pause,
    Next,
    Previous,
    Stop,
    Seek(f64),
    Position(f64),
    Raise,
}

#[derive(PartialEq, Clone, Copy, Default)]
enum State {
    #[default]
    Stopped,
    Paused,
    Playing,
}

/// What the system is shown: the item, title, line under it, picture, length in seconds, and
/// whether it plays.
#[derive(PartialEq, Default)]
#[allow(dead_code, reason = "each system shows only some of these")]
struct Shown {
    id: i64,
    title: String,
    artist: String,
    art: String,
    length: f64,
    state: State,
}

/// Puts the player among the system's media players, for as long as the player lives.
pub fn start(window: &mut Window, cx: &mut Context<Player>) {
    let (send, mut commands) = mpsc::unbounded();
    let controls = system::Controls::new(send, window);
    cx.spawn_in(window, async move |this, cx| {
        // Without the system's media service, as without a D-Bus session, there's nothing to reach.
        let Some(controls) = controls.await else {
            return;
        };
        // Carries out what the system asks.
        let mut obeying = cx.clone();
        let obey = async {
            while let Some(command) = commands.next().await {
                this.update_in(&mut obeying, |player, window, cx| player.obey(command, window, cx)).ok();
            }
        };
        // Tells the system what plays, once a second, all of it as it changes.
        let follow = async {
            let mut shown = Shown::default();
            while let Ok((now, position)) = this.read_with(cx, |player, _| player.shown()) {
                match now == shown {
                    true => controls.position(&now, position),
                    false => controls.show(&now, position).await,
                }
                shown = now;
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        };
        futures::future::join3(controls.run(), obey, follow).await;
    })
    .detach();
}

impl Player {
    /// What plays, as the system is shown it, and how far into it playback is.
    fn shown(&self) -> (Shown, f64) {
        let mpv = &self.video.mpv;
        let Some(item) = &self.playing else {
            return (Shown::default(), 0.);
        };
        let title = match item.kind {
            Kind::Video => mpv.text("media-title"),
            Kind::Live | Kind::Movie | Kind::Series | Kind::Episode => item.title.clone(),
        };
        let state = match mpv.flag("pause") {
            true => State::Paused,
            false => State::Playing,
        };
        let shown = Shown {
            id: item.id,
            title,
            artist: self.subtitle(item),
            art: item.logo.clone(),
            length: mpv.number("duration"),
            state,
        };
        (shown, mpv.number("time-pos"))
    }

    fn obey(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let mpv = &self.video.mpv;
        match command {
            Command::Toggle => mpv.command(&["cycle", "pause"]),
            Command::Play => mpv.command(&["set", "pause", "no"]),
            Command::Pause => mpv.command(&["set", "pause", "yes"]),
            Command::Next => self.zap(1, cx),
            Command::Previous => self.zap(-1, cx),
            Command::Stop => self.close(window, cx),
            Command::Seek(offset) => mpv.command(&["seek", &offset.to_string()]),
            Command::Position(position) => mpv.command(&["seek", &position.to_string(), "absolute"]),
            Command::Raise => window.activate_window(),
        }
    }
}
