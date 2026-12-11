//! The native surface mpv draws into: one small module per platform.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "linux")]
mod x11;

use crate::mpv::Mpv;
use gpui_kit::{App, NativeView, Pixels, Size, Window};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawWindowHandle};
use std::sync::Arc;

pub struct Video {
    pub mpv: Arc<Mpv>,
    /// The element showing the video where GPUI lays out native views itself (macOS).
    pub view: Option<NativeView>,
    /// Places the surface over the video area: its left edge, width and height in logical
    /// pixels, then the scale. The area always starts at the window's top.
    resize: Box<dyn FnMut(f32, f32, f32, f32)>,
}

impl Video {
    pub fn resize(&mut self, left: Pixels, area: Size<Pixels>, scale: f32) {
        (self.resize)(left.into(), area.width.into(), area.height.into(), scale);
    }
}

/// Puts a video surface in the window, with an mpv drawing into it.
#[cfg_attr(not(target_os = "macos"), expect(unused_variables))]
pub fn open(window: &mut Window, cx: &mut App) -> Video {
    let handle = window.window_handle().unwrap().as_raw();
    let display = window.display_handle().unwrap().as_raw();
    match (handle, display) {
        #[cfg(target_os = "linux")]
        (RawWindowHandle::Xcb(handle), _) => x11::open(handle.window.get()),
        #[cfg(target_os = "linux")]
        (RawWindowHandle::Wayland(handle), raw_window_handle::RawDisplayHandle::Wayland(display)) => {
            wayland::open(display.display.as_ptr(), handle.surface.as_ptr())
        }
        #[cfg(target_os = "windows")]
        (RawWindowHandle::Win32(handle), _) => windows::open(handle.hwnd.get()),
        #[cfg(target_os = "macos")]
        (RawWindowHandle::AppKit(_), _) => macos::open(window, cx),
        _ => unreachable!("GPUI makes only the windows matched above"),
    }
}
