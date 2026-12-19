//! Windows: a child window inside GPUI's window, handed to mpv as `wid`. mpv draws into it
//! itself with Direct3D 11. GPUI composites its own content beneath child windows.

use super::Video;
use crate::mpv::Mpv;
use std::ffi::c_void;
use std::ptr::null;
use std::sync::Arc;

pub fn open(parent: isize) -> Video {
    // A plain `STATIC` window needs no class of its own. Disabled, it leaves the mouse to GPUI.
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    let style = WS_CHILD | WS_VISIBLE | WS_DISABLED;
    let child = unsafe { CreateWindowExW(0, class.as_ptr(), null(), style, 0, 0, 1, 1, parent, 0, 0, null()) };

    Video {
        mpv: Arc::new(Mpv::new(&[("wid", &child.to_string())])),
        view: None,
        resize: Box::new(move |[left, top, width, height], scale| unsafe {
            MoveWindow(child, (left * scale) as i32, (top * scale) as i32, (width * scale) as i32, (height * scale) as i32, 1);
        }),
        placed: Default::default(),
        release: Box::new(|| {}),
    }
}

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_DISABLED: u32 = 0x0800_0000;

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: isize,
        menu: isize,
        instance: isize,
        param: *const c_void,
    ) -> isize;
    fn MoveWindow(window: isize, x: i32, y: i32, width: i32, height: i32, repaint: i32) -> i32;
}
