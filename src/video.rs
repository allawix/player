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
use gpui_kit::{App, Bounds, NativeView, Pixels, Window};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawWindowHandle};
use std::sync::Arc;

pub struct Video {
    pub mpv: Arc<Mpv>,
    /// The element showing the video where GPUI lays out native views itself (macOS).
    pub view: Option<NativeView>,
    /// Places the surface over the video area: its left and top edges, width and height in
    /// logical pixels, then the scale.
    resize: Box<dyn FnMut([f32; 4], f32)>,
    /// Where the surface is, as last placed.
    placed: ([f32; 4], f32),
    /// Lets go of what mpv draws with, before mpv ends.
    release: Box<dyn FnOnce()>,
}

impl Video {
    /// Places the surface over `area`. The window draws often, but the surface moves only when
    /// the area changes: each move reaches the system's windowing and mpv's renderer.
    pub fn resize(&mut self, area: Bounds<Pixels>, scale: f32) {
        let (origin, size) = (area.origin, area.size);
        let placed: ([f32; 4], f32) = ([origin.x.into(), origin.y.into(), size.width.into(), size.height.into()], scale);
        if placed != self.placed {
            self.placed = placed;
            (self.resize)(placed.0, placed.1);
        }
    }

    /// Ends mpv for good, so that none of its threads outlive the app's windows and libraries.
    pub fn close(&mut self) {
        std::mem::replace(&mut self.release, Box::new(|| {}))();
        unsafe { self.mpv.destroy() };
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
