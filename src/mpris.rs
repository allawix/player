//! Linux: the desktop's media controls, over MPRIS. The desktop shows what plays, and its
//! media keys and applets play, pause, switch, stop and seek it.

use crate::Player;
use crate::db::Kind;
use futures::StreamExt;
use futures::channel::mpsc;
use gpui_kit::{Context, Window};
use mpris_server::{Metadata, PlaybackStatus, Player as Mpris, Time, TrackId};
use std::time::Duration;

/// What the desktop asks of the player.
#[derive(Clone, Copy)]
enum Command {
    Toggle,
    Play,
    Pause,
    Next,
    Previous,
    Stop,
    Seek(Time),
    Position(Time),
    Raise,
}

/// What the desktop is shown: the item, title, line under it, picture and length, and whether
/// it plays.
#[derive(PartialEq, Default)]
struct Shown {
    id: i64,
    title: String,
    artist: String,
    art: String,
    length: i64,
    status: Option<PlaybackStatus>,
}

/// Puts the player among the desktop's media players, for as long as the player lives.
pub fn start(window: &mut Window, cx: &mut Context<Player>) {
    cx.spawn_in(window, async move |this, cx| {
        // Without a D-Bus session, there are no media controls to reach.
        let Ok(mpris) = Mpris::builder("player")
            .identity("Player")
            .can_play(true)
            .can_pause(true)
            .can_go_next(true)
            .can_go_previous(true)
            .can_seek(true)
            .can_raise(true)
            .build()
            .await
        else {
            return;
        };
        let (send, mut commands) = mpsc::unbounded();
        let sender = |command: Command| {
            let send = send.clone();
            move |_: &Mpris| {
                send.unbounded_send(command).ok();
            }
        };
        mpris.connect_play_pause(sender(Command::Toggle));
        mpris.connect_play(sender(Command::Play));
        mpris.connect_pause(sender(Command::Pause));
        mpris.connect_next(sender(Command::Next));
        mpris.connect_previous(sender(Command::Previous));
        mpris.connect_stop(sender(Command::Stop));
        mpris.connect_raise(sender(Command::Raise));
        let seek = send.clone();
        mpris.connect_seek(move |_, offset| {
            seek.unbounded_send(Command::Seek(offset)).ok();
        });
        mpris.connect_set_position(move |_, _, position| {
            send.unbounded_send(Command::Position(position)).ok();
        });

        // Carries out what the desktop asks.
        let mut obeying = cx.clone();
        let obey = async {
            while let Some(command) = commands.next().await {
                this.update_in(&mut obeying, |player, window, cx| player.obey(command, window, cx)).ok();
            }
        };
        // Tells the desktop what plays, once a second, as it changes.
        let follow = async {
            let mut shown = Shown::default();
            while let Ok((now, position)) = this.read_with(cx, |player, _| player.shown()) {
                if now != shown {
                    mpris.set_metadata(now.metadata()).await.ok();
                    mpris.set_playback_status(now.status.unwrap_or(PlaybackStatus::Stopped)).await.ok();
                    shown = now;
                }
                mpris.set_position(position);
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        };
        futures::future::join3(mpris.run(), obey, follow).await;
    })
    .detach();
}

impl Shown {
    fn metadata(&self) -> Metadata {
        // Seeking to a position names the track, by the playing item's id.
        let track = TrackId::try_from(format!("/player/item/{}", self.id)).unwrap();
        Metadata::builder()
            .trackid(track)
            .title(self.title.clone())
            .artist([self.artist.clone()])
            .art_url(self.art.clone())
            .length(Time::from_micros(self.length))
            .build()
    }
}

impl Player {
    /// What plays, as the desktop is shown it, and how far into it playback is.
    fn shown(&self) -> (Shown, Time) {
        let mpv = &self.video.mpv;
        let micros = |seconds: f64| (seconds * 1e6) as i64;
        let Some(item) = &self.playing else {
            return (Shown::default(), Time::ZERO);
        };
        let title = match item.kind {
            Kind::Video => mpv.text("media-title"),
            Kind::Live | Kind::Movie | Kind::Series | Kind::Episode => item.title.clone(),
        };
        let status = match mpv.flag("pause") {
            true => PlaybackStatus::Paused,
            false => PlaybackStatus::Playing,
        };
        let shown = Shown {
            id: item.id,
            title,
            artist: self.subtitle(item),
            art: item.logo.clone(),
            length: micros(mpv.number("duration")),
            status: Some(status),
        };
        (shown, Time::from_micros(micros(mpv.number("time-pos"))))
    }

    fn obey(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let mpv = &self.video.mpv;
        let seconds = |time: Time| (time.as_micros() as f64 / 1e6).to_string();
        match command {
            Command::Toggle => mpv.command(&["cycle", "pause"]),
            Command::Play => mpv.command(&["set", "pause", "no"]),
            Command::Pause => mpv.command(&["set", "pause", "yes"]),
            Command::Next => self.zap(1, cx),
            Command::Previous => self.zap(-1, cx),
            Command::Stop => self.close(window, cx),
            Command::Seek(offset) => mpv.command(&["seek", &seconds(offset)]),
            Command::Position(position) => mpv.command(&["seek", &seconds(position), "absolute"]),
            Command::Raise => window.activate_window(),
        }
    }
}
