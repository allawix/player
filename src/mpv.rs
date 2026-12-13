//! The few libmpv calls the player makes, declared by hand.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::null;

/// A running mpv. Its client API is thread safe, so it can be shared freely.
pub struct Mpv(pub *mut c_void);

unsafe impl Send for Mpv {}
unsafe impl Sync for Mpv {}

impl Mpv {
    /// Starts mpv with `options` on top of the player's defaults.
    pub fn new(options: &[(&str, &str)]) -> Self {
        // libmpv refuses to start unless numbers are formatted the C way.
        unsafe { libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr()) };

        let mpv = Self(unsafe { mpv_create() });
        // mpv only draws: clicks and keys over the video pass through to the player's window.
        // Closed captions carried inside the video are listed as a subtitle track.
        let defaults = [
            ("hwdec", "auto-safe"),
            ("keep-open", "yes"),
            ("input-cursor", "no"),
            ("input-vo-keyboard", "no"),
            ("sub-create-cc-track", "yes"),
        ];
        for (name, value) in defaults.iter().chain(options) {
            let (name, value) = (CString::new(*name).unwrap(), CString::new(*value).unwrap());
            unsafe { mpv_set_option_string(mpv.0, name.as_ptr(), value.as_ptr()) };
        }
        unsafe { mpv_initialize(mpv.0) };
        mpv
    }

    /// Runs an input command, such as `["seek", "5"]`.
    pub fn command(&self, args: &[&str]) {
        let args: Vec<CString> = args.iter().map(|arg| CString::new(*arg).unwrap()).collect();
        let mut argv: Vec<*const c_char> = args.iter().map(|arg| arg.as_ptr()).collect();
        argv.push(null());
        unsafe { mpv_command(self.0, argv.as_mut_ptr()) };
    }

    /// Reads a number property, or 0 while it has no value.
    pub fn number(&self, name: &str) -> f64 {
        let (name, mut value) = (CString::new(name).unwrap(), 0.0);
        unsafe { mpv_get_property(self.0, name.as_ptr(), FORMAT_DOUBLE, (&raw mut value).cast()) };
        value
    }

    /// Reads a property as text, or an empty string while it has no value.
    pub fn text(&self, name: &str) -> String {
        let name = CString::new(name).unwrap();
        let value = unsafe { mpv_get_property_string(self.0, name.as_ptr()) };
        if value.is_null() {
            return String::new();
        }
        let text = unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned();
        unsafe { mpv_free(value.cast()) };
        text
    }

    /// Ends mpv, waiting for its playback and threads to stop. Nothing may use it after.
    pub unsafe fn destroy(&self) {
        unsafe { mpv_terminate_destroy(self.0) };
    }

    /// Reads a yes/no property.
    pub fn flag(&self, name: &str) -> bool {
        let (name, mut value) = (CString::new(name).unwrap(), 0 as c_int);
        unsafe { mpv_get_property(self.0, name.as_ptr(), FORMAT_FLAG, (&raw mut value).cast()) };
        value != 0
    }
}

const FORMAT_FLAG: c_int = 3;
const FORMAT_DOUBLE: c_int = 5;

// On Windows the player links straight to the DLL that mpv's Windows builds ship, so building
// needs no import library. It's loaded late, on first use, so `unpack` can put it in place first.
#[cfg_attr(windows, link(name = "libmpv-2", kind = "raw-dylib"))]
#[cfg_attr(not(windows), link(name = "mpv"))]
unsafe extern "C" {
    fn mpv_create() -> *mut c_void;
    fn mpv_set_option_string(mpv: *mut c_void, name: *const c_char, value: *const c_char) -> c_int;
    fn mpv_initialize(mpv: *mut c_void) -> c_int;
    fn mpv_command(mpv: *mut c_void, args: *mut *const c_char) -> c_int;
    fn mpv_get_property(mpv: *mut c_void, name: *const c_char, format: c_int, data: *mut c_void) -> c_int;
    fn mpv_get_property_string(mpv: *mut c_void, name: *const c_char) -> *mut c_char;
    fn mpv_free(data: *mut c_void);
    fn mpv_terminate_destroy(mpv: *mut c_void);
}

/// The render API, for where mpv draws into a surface the player made (Wayland).
#[cfg(target_os = "linux")]
pub mod render {
    use std::ffi::{c_char, c_int, c_void};

    #[repr(C)]
    pub struct RenderParam {
        pub kind: c_int,
        pub data: *mut c_void,
    }

    #[repr(C)]
    pub struct OpenGlInitParams {
        pub get_proc_address: unsafe extern "C" fn(ctx: *mut c_void, name: *const c_char) -> *mut c_void,
        pub get_proc_address_ctx: *mut c_void,
    }

    #[repr(C)]
    pub struct OpenGlFbo {
        pub fbo: c_int,
        pub w: c_int,
        pub h: c_int,
        pub internal_format: c_int,
    }

    pub const RENDER_PARAM_INVALID: c_int = 0;
    pub const RENDER_PARAM_API_TYPE: c_int = 1;
    pub const RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
    pub const RENDER_PARAM_OPENGL_FBO: c_int = 3;
    pub const RENDER_PARAM_FLIP_Y: c_int = 4;
    pub const RENDER_PARAM_WL_DISPLAY: c_int = 9;

    #[link(name = "mpv")]
    unsafe extern "C" {
        pub fn mpv_render_context_create(res: *mut *mut c_void, mpv: *mut c_void, params: *mut RenderParam) -> c_int;
        pub fn mpv_render_context_set_update_callback(
            ctx: *mut c_void,
            callback: unsafe extern "C" fn(ctx: *mut c_void),
            callback_ctx: *mut c_void,
        );
        pub fn mpv_render_context_update(ctx: *mut c_void) -> u64;
        pub fn mpv_render_context_render(ctx: *mut c_void, params: *mut RenderParam) -> c_int;
        pub fn mpv_render_context_free(ctx: *mut c_void);
    }
}

/// On Windows, libmpv travels inside the player, so the player is a single file. Before the
/// first call into libmpv it's written to the player's data folder, when not there already,
/// and loaded from there.
#[cfg(windows)]
pub fn unpack() {
    use std::os::windows::ffi::OsStrExt;
    static DLL: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/libmpv-2.dll"));
    let path = crate::db::folder().join("libmpv-2.dll");
    if std::fs::metadata(&path).map(|file| file.len()).ok() != Some(DLL.len() as u64) {
        std::fs::create_dir_all(crate::db::folder()).unwrap();
        std::fs::write(&path, DLL).unwrap();
    }
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe { LoadLibraryW(path.as_ptr()) };
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
}
