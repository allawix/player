//! Wayland: a subsurface of GPUI's surface, as VLC 4 does it. mpv can't take a Wayland surface
//! as `wid`, so the player gives the subsurface an OpenGL context and mpv renders into it
//! itself through its render API. The compositor puts the two surfaces together.

use super::Video;
use crate::mpv::{Mpv, render};
use khronos_egl as egl;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_client::protocol::wl_subsurface::WlSubsurface;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_egl::WlEglSurface;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

/// What wakes the render thread.
enum Message {
    Frame,
    Resize(i32, i32),
    Close,
}

pub fn open(display: *mut c_void, parent: *mut c_void) -> Video {
    // Talk to the compositor over GPUI's own connection, on a queue of our own.
    let conn = Connection::from_backend(unsafe { Backend::from_foreign_display(display.cast()) });
    let (globals, queue) = registry_queue_init::<State>(&conn).unwrap();
    let qh = queue.handle();
    let compositor: WlCompositor = globals.bind(&qh, 1..=6, ()).unwrap();
    let subcompositor: WlSubcompositor = globals.bind(&qh, 1..=1, ()).unwrap();
    let viewporter: WpViewporter = globals.bind(&qh, 1..=1, ()).unwrap();
    let parent = unsafe { ObjectId::from_ptr(WlSurface::interface(), parent.cast()) }.unwrap();
    let parent = WlSurface::from_id(&conn, parent).unwrap();

    let surface = compositor.create_surface(&qh, ());
    // An empty input region lets clicks on the video fall through to GPUI.
    surface.set_input_region(Some(&compositor.create_region(&qh, ())));
    let subsurface = subcompositor.get_subsurface(&surface, &parent, &qh, ());
    subsurface.set_desync();
    let viewport = viewporter.get_viewport(&surface, &qh, ());
    conn.flush().unwrap();
    // The queue only ever holds events the player ignores, and lives as long as the app.
    std::mem::forget(queue);

    let mpv = Arc::new(Mpv::new(&[("vo", "libmpv")]));
    let (sender, receiver) = mpsc::channel();
    let thread = thread::spawn({
        let (mpv, sender, surface, display) = (mpv.clone(), sender.clone(), surface.id(), display as usize);
        move || render(&mpv, display as *mut c_void, surface, sender, receiver)
    });
    let close = sender.clone();

    Video {
        mpv,
        view: None,
        resize: Box::new(move |[left, top, width, height], scale| {
            // GPUI's surface takes the new position with its next frame.
            subsurface.set_position(left as i32, top as i32);
            // The buffer has the area's physical size, and the compositor shows it at its logical size.
            viewport.set_destination(width as i32, height as i32);
            conn.flush().unwrap();
            sender.send(Message::Resize((width * scale) as i32, (height * scale) as i32)).unwrap();
        }),
        // The render thread frees its render context, as mpv requires before it ends.
        placed: Default::default(),
        release: Box::new(move || {
            close.send(Message::Close).unwrap();
            thread.join().unwrap();
        }),
    }
}

/// Owns the OpenGL context and draws a frame each time mpv has one or the area resizes.
fn render(mpv: &Mpv, display: *mut c_void, surface: ObjectId, sender: Sender<Message>, receiver: Receiver<Message>) {
    let egl = egl::Instance::new(egl::Static);
    let egl_display = unsafe { egl.get_display(display) }.unwrap();
    egl.initialize(egl_display).unwrap();
    egl.bind_api(egl::OPENGL_API).unwrap();
    let config = egl.choose_first_config(egl_display, &CONFIG).unwrap().unwrap();
    let context = egl.create_context(egl_display, config, None, &[egl::NONE]).unwrap();
    let window = WlEglSurface::new(surface, 1, 1).unwrap();
    let egl_surface =
        unsafe { egl.create_window_surface(egl_display, config, window.ptr() as egl::NativeWindowType, None) }.unwrap();
    egl.make_current(egl_display, Some(egl_surface), Some(egl_surface), Some(context)).unwrap();
    // mpv times the frames, so presenting must never wait on the compositor.
    egl.swap_interval(egl_display, 0).unwrap();

    let mut init = render::OpenGlInitParams { get_proc_address, get_proc_address_ctx: null_mut() };
    let mut params = [
        param(render::RENDER_PARAM_API_TYPE, c"opengl".as_ptr().cast_mut().cast()),
        param(render::RENDER_PARAM_OPENGL_INIT_PARAMS, (&raw mut init).cast()),
        param(render::RENDER_PARAM_WL_DISPLAY, display),
        param(render::RENDER_PARAM_INVALID, null_mut()),
    ];
    let mut mpv_context = null_mut();
    unsafe { render::mpv_render_context_create(&mut mpv_context, mpv.0, params.as_mut_ptr()) };
    // The callback's sender lives as long as the render context, which is as long as the app.
    let sender = Box::into_raw(Box::new(sender));
    unsafe { render::mpv_render_context_set_update_callback(mpv_context, on_update, sender.cast()) };

    let (mut width, mut height) = (1, 1);
    for message in receiver {
        match message {
            Message::Frame => {}
            Message::Resize(w, h) => {
                window.resize(w, h, 0, 0);
                (width, height) = (w, h);
            }
            Message::Close => break,
        }
        unsafe { render::mpv_render_context_update(mpv_context) };
        let mut fbo = render::OpenGlFbo { fbo: 0, w: width, h: height, internal_format: 0 };
        let mut flip_y: c_int = 1;
        let mut params = [
            param(render::RENDER_PARAM_OPENGL_FBO, (&raw mut fbo).cast()),
            param(render::RENDER_PARAM_FLIP_Y, (&raw mut flip_y).cast()),
            param(render::RENDER_PARAM_INVALID, null_mut()),
        ];
        unsafe { render::mpv_render_context_render(mpv_context, params.as_mut_ptr()) };
        egl.swap_buffers(egl_display, egl_surface).unwrap();
    }
    unsafe { render::mpv_render_context_free(mpv_context) };
}

/// An opaque window surface that OpenGL can draw into.
#[rustfmt::skip]
const CONFIG: [egl::Int; 11] = [
    egl::SURFACE_TYPE, egl::WINDOW_BIT,
    egl::RENDERABLE_TYPE, egl::OPENGL_BIT,
    egl::RED_SIZE, 8,
    egl::GREEN_SIZE, 8,
    egl::BLUE_SIZE, 8,
    egl::NONE,
];

fn param(kind: c_int, data: *mut c_void) -> render::RenderParam {
    render::RenderParam { kind, data }
}

/// Called by mpv, on a thread of its own, when it has a new frame.
unsafe extern "C" fn on_update(sender: *mut c_void) {
    unsafe { (*sender.cast::<Sender<Message>>()).send(Message::Frame).ok() };
}

/// Called by mpv to find OpenGL functions.
unsafe extern "C" fn get_proc_address(_: *mut c_void, name: *const c_char) -> *mut c_void {
    let name = unsafe { CStr::from_ptr(name) }.to_str().unwrap();
    egl::Instance::new(egl::Static).get_proc_address(name).map_or(null_mut(), |f| f as *mut c_void)
}

/// The player's Wayland objects send no events it needs.
struct State;

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: ignore WlCompositor);
delegate_noop!(State: ignore WlSubcompositor);
delegate_noop!(State: ignore WlSubsurface);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WlRegion);
delegate_noop!(State: ignore WpViewporter);
delegate_noop!(State: ignore WpViewport);
