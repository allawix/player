//! Linux: MPRIS, over D-Bus.

use super::{Command, Shown, State};
use futures::channel::mpsc::UnboundedSender;
use gpui_kit::Window;
use mpris_server::{LocalServerRunTask, Metadata, PlaybackStatus, Player, Time, TrackId};

pub struct Controls(Player);

impl Controls {
    pub fn new(send: UnboundedSender<Command>, _: &Window) -> impl Future<Output = Option<Self>> + 'static {
        async move {
            let player = Player::builder("player")
                .identity("Player")
                .can_play(true)
                .can_pause(true)
                .can_go_next(true)
                .can_go_previous(true)
                .can_seek(true)
                .can_raise(true)
                .build()
                .await
                .ok()?;
            let on = |command: Command| {
                let send = send.clone();
                move |_: &Player| {
                    send.unbounded_send(command).ok();
                }
            };
            player.connect_play_pause(on(Command::Toggle));
            player.connect_play(on(Command::Play));
            player.connect_pause(on(Command::Pause));
            player.connect_next(on(Command::Next));
            player.connect_previous(on(Command::Previous));
            player.connect_stop(on(Command::Stop));
            player.connect_raise(on(Command::Raise));
            let seek = send.clone();
            player.connect_seek(move |_, offset| {
                seek.unbounded_send(Command::Seek(seconds(offset))).ok();
            });
            player.connect_set_position(move |_, _, position| {
                send.unbounded_send(Command::Position(seconds(position))).ok();
            });
            Some(Self(player))
        }
    }

    /// Serves the desktop's requests, for as long as the controls live.
    pub fn run(&self) -> LocalServerRunTask {
        self.0.run()
    }

    pub async fn show(&self, shown: &Shown, position: f64) {
        // Seeking to a position names the track, by the playing item's id.
        let track = TrackId::try_from(format!("/player/item/{}", shown.id)).unwrap();
        let metadata = Metadata::builder()
            .trackid(track)
            .title(shown.title.clone())
            .artist([shown.artist.clone()])
            .art_url(shown.art.clone())
            .length(time(shown.length))
            .build();
        let status = match shown.state {
            State::Stopped => PlaybackStatus::Stopped,
            State::Paused => PlaybackStatus::Paused,
            State::Playing => PlaybackStatus::Playing,
        };
        self.0.set_metadata(metadata).await.ok();
        self.0.set_playback_status(status).await.ok();
        self.position(shown, position);
    }

    pub fn position(&self, _: &Shown, position: f64) {
        self.0.set_position(time(position));
    }
}

fn time(seconds: f64) -> Time {
    Time::from_micros((seconds * 1e6) as i64)
}

fn seconds(time: Time) -> f64 {
    time.as_micros() as f64 / 1e6
}
