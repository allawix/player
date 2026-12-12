//! macOS: Now Playing, in Control Center and on the media keys.

use super::{Command, Shown, State};
use block2::RcBlock;
use futures::channel::mpsc::UnboundedSender;
use gpui_kit::Window;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use objc2_media_player::{
    MPChangePlaybackPositionCommandEvent, MPMediaItemPropertyArtist, MPMediaItemPropertyPlaybackDuration,
    MPMediaItemPropertyTitle, MPNowPlayingInfoCenter, MPNowPlayingInfoPropertyElapsedPlaybackTime,
    MPNowPlayingInfoPropertyPlaybackRate, MPNowPlayingPlaybackState, MPRemoteCommand, MPRemoteCommandCenter,
    MPRemoteCommandEvent, MPRemoteCommandHandlerStatus,
};
use std::ptr::NonNull;

pub struct Controls(Retained<MPNowPlayingInfoCenter>);

impl Controls {
    pub fn new(send: UnboundedSender<Command>, _: &Window) -> impl Future<Output = Option<Self>> + 'static {
        let commands = unsafe { MPRemoteCommandCenter::sharedCommandCenter() };
        unsafe {
            on(&commands.togglePlayPauseCommand(), &send, |_| Command::Toggle);
            on(&commands.playCommand(), &send, |_| Command::Play);
            on(&commands.pauseCommand(), &send, |_| Command::Pause);
            on(&commands.nextTrackCommand(), &send, |_| Command::Next);
            on(&commands.previousTrackCommand(), &send, |_| Command::Previous);
            on(&commands.stopCommand(), &send, |_| Command::Stop);
            on(&commands.changePlaybackPositionCommand(), &send, |event| {
                let event = event.cast::<MPChangePlaybackPositionCommandEvent>();
                Command::Position(event.as_ref().positionTime())
            });
        }
        std::future::ready(Some(Self(unsafe { MPNowPlayingInfoCenter::defaultCenter() })))
    }

    /// The system calls back on the main thread: there's nothing to serve.
    pub fn run(&self) -> impl Future<Output = ()> {
        std::future::pending()
    }

    pub async fn show(&self, shown: &Shown, position: f64) {
        let state = match shown.state {
            State::Stopped => MPNowPlayingPlaybackState::Stopped,
            State::Paused => MPNowPlayingPlaybackState::Paused,
            State::Playing => MPNowPlayingPlaybackState::Playing,
        };
        unsafe { self.0.setPlaybackState(state) };
        self.position(shown, position);
    }

    pub fn position(&self, shown: &Shown, position: f64) {
        let (title, artist) = (NSString::from_str(&shown.title), NSString::from_str(&shown.artist));
        let length = NSNumber::numberWithDouble(shown.length);
        let elapsed = NSNumber::numberWithDouble(position);
        // From the rate, the system moves the position on itself between updates.
        let rate = NSNumber::numberWithDouble(f64::from(u8::from(shown.state == State::Playing)));
        let keys = unsafe {
            [
                MPMediaItemPropertyTitle,
                MPMediaItemPropertyArtist,
                MPMediaItemPropertyPlaybackDuration,
                MPNowPlayingInfoPropertyElapsedPlaybackTime,
                MPNowPlayingInfoPropertyPlaybackRate,
            ]
        };
        let objects: [&AnyObject; 5] = [&title, &artist, &length, &elapsed, &rate];
        let info = NSDictionary::from_slices(&keys, &objects);
        unsafe { self.0.setNowPlayingInfo(Some(&*info)) };
    }
}

/// Makes a command the system sends into one of the player's. The command center keeps the
/// handler.
fn on(command: &MPRemoteCommand, send: &UnboundedSender<Command>, of: fn(NonNull<MPRemoteCommandEvent>) -> Command) {
    let send = send.clone();
    let handler = RcBlock::new(move |event: NonNull<MPRemoteCommandEvent>| {
        send.unbounded_send(of(event)).ok();
        MPRemoteCommandHandlerStatus::Success
    });
    let _target = unsafe { command.addTargetWithHandler(&handler) };
}
