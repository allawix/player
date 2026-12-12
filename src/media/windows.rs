//! Windows: the System Media Transport Controls, the media overlay that media keys bring up.

use super::{Command, Shown, State};
use futures::channel::mpsc::UnboundedSender;
use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs, SystemMediaTransportControls,
    SystemMediaTransportControlsButton as Button, SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::core::{HSTRING, Result, factory};

pub struct Controls(SystemMediaTransportControls);

impl Controls {
    pub fn new(send: UnboundedSender<Command>, window: &Window) -> impl Future<Output = Option<Self>> + 'static {
        std::future::ready(Self::open(send, window).ok())
    }

    /// The window's controls, which the system tells of its buttons and of seeking.
    fn open(send: UnboundedSender<Command>, window: &Window) -> Result<Self> {
        // GPUI's windows have a `window_handle` of their own: this is raw-window-handle's.
        let RawWindowHandle::Win32(handle) = HasWindowHandle::window_handle(window).unwrap().as_raw() else {
            unreachable!("GPUI makes only Win32 windows on Windows")
        };
        let interop = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
        let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(HWND(handle.hwnd.get() as _)) }?;
        controls.SetIsEnabled(true)?;
        controls.SetIsPlayEnabled(true)?;
        controls.SetIsPauseEnabled(true)?;
        controls.SetIsNextEnabled(true)?;
        controls.SetIsPreviousEnabled(true)?;
        controls.SetIsStopEnabled(true)?;
        let pressed = send.clone();
        controls.ButtonPressed(&TypedEventHandler::<SystemMediaTransportControls, SystemMediaTransportControlsButtonPressedEventArgs>::new(
            move |_, args| {
                let command = match args.ok()?.Button()? {
                    Button::Play => Command::Play,
                    Button::Pause => Command::Pause,
                    Button::Next => Command::Next,
                    Button::Previous => Command::Previous,
                    Button::Stop => Command::Stop,
                    // The buttons left are those the controls don't enable.
                    _ => return Ok(()),
                };
                pressed.unbounded_send(command).ok();
                Ok(())
            },
        ))?;
        controls.PlaybackPositionChangeRequested(&TypedEventHandler::<SystemMediaTransportControls, PlaybackPositionChangeRequestedEventArgs>::new(
            move |_, args| {
                let position = args.ok()?.RequestedPlaybackPosition()?;
                send.unbounded_send(Command::Position(position.Duration as f64 / 1e7)).ok();
                Ok(())
            },
        ))?;
        Ok(Self(controls))
    }

    /// The system calls back on its own threads: there's nothing to serve.
    pub fn run(&self) -> impl Future<Output = ()> {
        std::future::pending()
    }

    pub async fn show(&self, shown: &Shown, position: f64) {
        self.display(shown).ok();
        self.position(shown, position);
    }

    fn display(&self, shown: &Shown) -> Result<()> {
        let status = match shown.state {
            State::Stopped => MediaPlaybackStatus::Stopped,
            State::Paused => MediaPlaybackStatus::Paused,
            State::Playing => MediaPlaybackStatus::Playing,
        };
        self.0.SetPlaybackStatus(status)?;
        let display = self.0.DisplayUpdater()?;
        display.SetType(MediaPlaybackType::Video)?;
        let video = display.VideoProperties()?;
        video.SetTitle(&HSTRING::from(shown.title.as_str()))?;
        video.SetSubtitle(&HSTRING::from(shown.artist.as_str()))?;
        // Without a picture, as when there's no address of one, the overlay shows none.
        let art = Uri::CreateUri(&HSTRING::from(shown.art.as_str()))
            .and_then(|address| RandomAccessStreamReference::CreateFromUri(&address));
        display.SetThumbnail(art.ok().as_ref())?;
        display.Update()
    }

    pub fn position(&self, shown: &Shown, position: f64) {
        self.timeline(shown.length, position).ok();
    }

    fn timeline(&self, length: f64, position: f64) -> Result<()> {
        // Times count in 100 nanoseconds.
        let time = |seconds: f64| TimeSpan { Duration: (seconds * 1e7) as i64 };
        let timeline = SystemMediaTransportControlsTimelineProperties::new()?;
        timeline.SetStartTime(time(0.))?;
        timeline.SetMinSeekTime(time(0.))?;
        timeline.SetEndTime(time(length))?;
        timeline.SetMaxSeekTime(time(length))?;
        timeline.SetPosition(time(position))?;
        self.0.UpdateTimelineProperties(&timeline)
    }
}
