//! X11: a child window inside GPUI's window, handed to mpv as `wid`. mpv draws into it itself.

use super::Video;
use crate::mpv::Mpv;
use std::sync::Arc;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt, CreateWindowAux, WindowClass};
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT};

pub fn open(parent: u32) -> Video {
    let (conn, _) = x11rb::connect(None).unwrap();
    let child = conn.generate_id().unwrap();
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        child,
        parent,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        COPY_FROM_PARENT,
        &CreateWindowAux::new(),
    )
    .unwrap();
    conn.map_window(child).unwrap();
    conn.flush().unwrap();

    Video {
        mpv: Arc::new(Mpv::new(&[("wid", &child.to_string())])),
        view: None,
        resize: Box::new(move |[left, top, width, height], scale| {
            let size = ConfigureWindowAux::new()
                .x((left * scale) as i32)
                .y((top * scale) as i32)
                .width((width * scale) as u32)
                .height((height * scale) as u32);
            conn.configure_window(child, &size).unwrap();
            conn.flush().unwrap();
        }),
        placed: Default::default(),
        release: Box::new(|| {}),
    }
}
