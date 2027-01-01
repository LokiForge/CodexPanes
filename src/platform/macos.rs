//! AppKit runs on the same main thread as Slint. The opaque owner stays on that
//! thread. Quartz, AX and NSWindow all use points, including on Retina screens.

use super::{Host, Viewport};
use std::ffi::{c_char, c_void, CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

#[repr(C)]
#[derive(Default)]
struct Rect {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Default)]
struct Reading {
    frame: Rect,
    sidebar: Rect,
    titlebar: f64,
    measured: u8,
}

const _: () =
    assert!(std::mem::size_of::<Reading>() == 48 && std::mem::offset_of!(Reading, measured) == 40);

extern "C" {
    fn cp_macos_new(view: *mut c_void) -> *mut c_void;
    fn cp_macos_drop(owner: *mut c_void);
    fn cp_macos_sample(owner: *mut c_void, out: *mut Reading) -> u8;
    fn cp_macos_material(owner: *mut c_void, enabled: u8, dark: u8) -> u8;
    fn cp_macos_place(owner: *mut c_void, rect: Rect);
    fn cp_macos_hide(owner: *mut c_void);
    fn cp_macos_new_standalone(owner: *mut c_void) -> u8;
    fn cp_macos_open(owner: *mut c_void, url: *const c_char) -> u8;
    fn cp_macos_open_update(url: *const c_char) -> u8;
    fn cp_macos_archive_cli(owner: *mut c_void, buffer: *mut c_char, capacity: usize) -> u8;
    fn cp_macos_system_dark() -> u8;
    fn cp_macos_action(owner: *mut c_void) -> u8;
    fn cp_macos_autostart() -> u8;
    fn cp_macos_set_autostart(enable: u8, error_code: *mut i64) -> u8;
    fn cp_macos_old_preferences() -> *mut c_char;
    fn cp_macos_free_preferences(data: *mut c_char);
}

/// Read legacy display preferences only when the shared JSON file is absent.
pub fn old_preferences() -> Option<String> {
    let data = unsafe { cp_macos_old_preferences() };
    if data.is_null() {
        return None;
    }
    // The bridge returns a newly allocated, NUL-terminated UTF-8 JSON buffer.
    let json = unsafe { CStr::from_ptr(data) }
        .to_str()
        .ok()
        .map(str::to_owned);
    unsafe { cp_macos_free_preferences(data) };
    json
}

pub struct Native {
    // Retained by cp_macos_new. The bridge references the winit window weakly.
    owner: *mut c_void,
}

impl Native {
    /// Call on the UI thread with the NSView from winit's AppKit window handle.
    pub fn new(handle: usize) -> Self {
        let owner = unsafe { cp_macos_new(handle as *mut c_void) };
        Self { owner }
    }

    pub fn sample(&mut self, _saved_width: Option<f64>, _scale: f64) -> Option<Host> {
        let mut data = Reading::default();
        if unsafe { cp_macos_sample(self.owner, &mut data) } == 0 {
            return None;
        }
        // No AX reading yet: shared layout uses saved_width and scale instead.
        let viewport = (data.measured != 0).then_some(Viewport {
            x: data.sidebar.x,
            y: data.sidebar.y,
            width: data.sidebar.width,
            height: data.sidebar.height,
        });
        Some(Host {
            x: data.frame.x,
            y: data.frame.y,
            width: data.frame.width,
            height: data.frame.height,
            dpi: 1.0,
            viewport,
            titlebar: data.titlebar,
        })
    }

    pub fn material(&mut self, enabled: bool, dark: bool) -> bool {
        unsafe { cp_macos_material(self.owner, enabled.into(), dark.into()) != 0 }
    }

    pub fn place(&mut self, x: i32, y: i32, w: u32, h: u32) {
        let rect = Rect {
            x,
            y,
            width: w,
            height: h,
        };
        unsafe { cp_macos_place(self.owner, rect) }
    }

    pub fn hide(&mut self) {
        unsafe { cp_macos_hide(self.owner) }
    }

    pub const STANDALONE_HINT: &'static str = "请在原生窗口按 ⌘⌥O 新建独立会话。";

    pub fn new_standalone(&self) -> Result<(), &'static str> {
        // A delayed activation failure is reported through action() on the next ticks.
        if unsafe { cp_macos_new_standalone(self.owner) } == 0 {
            return Err(Self::STANDALONE_HINT);
        }
        Ok(())
    }

    pub fn open(&self, url: &str) -> bool {
        let Ok(url) = CString::new(url) else {
            return false;
        };
        // NSWorkspace resolves the request asynchronously.
        unsafe { cp_macos_open(self.owner, url.as_ptr()) != 0 }
    }

    /// Keep browser links separate from the desktop-only codex:// handler.
    pub fn open_update(&self, url: &str) -> bool {
        if !crate::updates::allowed_link(url) {
            return false;
        }
        let Ok(url) = CString::new(url) else {
            return false;
        };
        unsafe { cp_macos_open_update(url.as_ptr()) != 0 }
    }

    /// Resolve afresh for each archive request. Never search PATH or another installation.
    pub fn archive_cli(&self) -> Option<PathBuf> {
        let mut buffer = [0u8; 4096];
        let found =
            unsafe { cp_macos_archive_cli(self.owner, buffer.as_mut_ptr().cast(), buffer.len()) };
        if found == 0 {
            return None;
        }
        let bytes = CStr::from_bytes_until_nul(&buffer).ok()?.to_bytes();
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(bytes));
        path.is_absolute().then_some(path)
    }

    pub fn system_dark(&self) -> bool {
        unsafe { cp_macos_system_dark() != 0 }
    }

    pub fn action(&mut self) -> u8 {
        unsafe { cp_macos_action(self.owner) }
    }

    pub fn autostart(&self) -> bool {
        unsafe { cp_macos_autostart() != 0 }
    }

    pub fn set_autostart(&mut self, enable: bool) -> Result<(), String> {
        let mut code = 0;
        match unsafe { cp_macos_set_autostart(u8::from(enable), &mut code) } {
            0 => Ok(()),
            1 => Err("请在「系统设置 → 通用 → 登录项」允许 Codex Panes。".into()),
            2 => Err("请先将 CodexPanes.app 放入「应用程序」并从那里启动。".into()),
            _ if code != 0 => Err(format!("无法更改登录项，请检查系统设置（错误 {code}）。")),
            _ => Err("无法确认登录项状态，请在系统设置中检查 Codex Panes。".into()),
        }
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        unsafe { cp_macos_drop(self.owner) }
    }
}
