//! macOS: an `NSView` that GPUI lays out as a native view, handed to mpv as `wid`. mpv adds
//! its own view inside it and draws there itself.

use super::Video;
use crate::mpv::Mpv;
use gpui_kit::{App, NativeView, Window};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use std::ptr::NonNull;
use std::sync::Arc;

pub fn open(window: &mut Window, cx: &mut App) -> Video {
    let view: Retained<AnyObject> = unsafe { msg_send![class!(NSView), new] };
    let native = unsafe { NativeView::new(NonNull::from(&*view).cast(), window, cx) }.unwrap();
    let wid = Retained::as_ptr(&view) as i64;

    Video {
        mpv: Arc::new(Mpv::new(&[("wid", &wid.to_string())])),
        view: Some(native),
        // GPUI sizes native views itself, from where their element is laid out.
        resize: Box::new(|_, _| {}),
        placed: Default::default(),
        release: Box::new(|| {}),
    }
}
