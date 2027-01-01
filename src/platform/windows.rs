//! Independent Slint tool window. Follow the client's immediate position in the
//! desktop stack. A short owner relationship protects thread-link activation.
use super::{Host, Viewport};
mod activation;
use std::{
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Dwm::{
        DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
    },
    System::{LibraryLoader::GetModuleHandleW, Registry::*, Threading::*},
    UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, IsWindowEnabled, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD,
            KEYBDINPUT, KEYEVENTF_KEYUP, VK_CONTROL, VK_LWIN, VK_MENU, VK_O, VK_RWIN, VK_SHIFT,
        },
        Shell::*,
        WindowsAndMessaging::*,
    },
};

#[link(name = "kernel32")]
extern "system" {
    fn GetPackageFamilyName(process: HANDLE, length: *mut u32, name: *mut u16) -> u32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

// The desktop client's own "New standalone chat" command explicitly clears
// activeProject. A plain new-thread URL leaves the previous project selected.
fn standalone_input() -> [INPUT; 6] {
    let keys = [VK_CONTROL, VK_MENU, VK_O, VK_O, VK_MENU, VK_CONTROL];
    std::array::from_fn(|i| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: keys[i],
                dwFlags: if i < 3 { 0 } else { KEYEVENTF_KEYUP },
                ..Default::default()
            },
        },
    })
}

fn pid(hwnd: HWND) -> u32 {
    let mut id = 0;
    unsafe { GetWindowThreadProcessId(hwnd, &mut id) };
    id
}

// A Store package identity survives app version changes. Hold this process's
// read-only handle so PID/HWND reuse after a client restart cannot pass a check.
fn is_desktop(process: HANDLE) -> bool {
    unsafe {
        let mut family = [0u16; 256];
        let mut size = family.len() as u32;
        let mut image = [0u16; 1024];
        let mut len = image.len() as u32;
        let ok = GetPackageFamilyName(process, &mut size, family.as_mut_ptr()) == 0
            && String::from_utf16_lossy(&family).starts_with("OpenAI.Codex_")
            && QueryFullProcessImageNameW(process, 0, image.as_mut_ptr(), &mut len) != 0;
        ok && String::from_utf16_lossy(&image[..len as usize])
            .rsplit('\\')
            .next()
            .is_some_and(|s| {
                s.eq_ignore_ascii_case("chatgpt.exe") || s.eq_ignore_ascii_case("codex.exe")
            })
    }
}

fn frame(hwnd: HWND) -> Option<RECT> {
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 || IsWindowEnabled(hwnd) == 0 {
            return None;
        }
        let mut cloaked = 0u32;
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&mut cloaked as *mut u32).cast(),
            4,
        );
        if cloaked != 0 {
            return None;
        }
        let mut r: RECT = zeroed();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut r as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        ) < 0
            && GetWindowRect(hwnd, &mut r) == 0
        {
            return None;
        }
        (r.right > r.left && r.bottom > r.top).then_some(r)
    }
}

fn avatar_down(host: HWND, r: RECT, dpi: f64, pane: Viewport) -> bool {
    // Only inspect the held primary button over the client's own account
    // corner. Never register a keyboard/mouse hook or retain cursor positions.
    unsafe {
        let mut p: POINT = zeroed();
        if GetForegroundWindow() != host
            || GetCursorPos(&mut p) == 0
            || p.x < r.left
            || p.x >= (pane.x + pane.width as i32).min(r.left + (300.0 * dpi) as i32)
            || p.y < pane.y + pane.height as i32
            || p.y >= r.bottom
            || GetAncestor(WindowFromPoint(p), GA_ROOT) != host
        {
            return false;
        }
        let primary = if GetSystemMetrics(SM_SWAPBUTTON) == 0 {
            1
        } else {
            2
        };
        GetAsyncKeyState(primary) < 0
    }
}

fn main_surface(hwnd: HWND) -> bool {
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let ext = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        // Chromium can drop the sizing frame when maximized or full-screen.
        if style & WS_CHILD != 0
            || ext & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0
            || !GetWindow(hwnd, GW_OWNER).is_null()
            || IsWindowVisible(hwnd) == 0
            || IsIconic(hwnd) != 0
            || IsWindowEnabled(hwnd) == 0
        {
            return false;
        }
        if style & (WS_THICKFRAME | WS_MAXIMIZEBOX) != 0 || IsZoomed(hwnd) != 0 {
            return true;
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
        n > 0 && String::from_utf16_lossy(&class[..n as usize]) == "Chrome_WidgetWin_1"
    }
}

struct Client {
    hwnd: HWND,
    pid: u32,
    thread: u32,
    process: HANDLE,
}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.process);
        }
    }
}

impl Client {
    fn identify(hwnd: HWND) -> Option<Self> {
        if hwnd.is_null() || !main_surface(hwnd) {
            return None;
        }
        unsafe {
            let mut pid = 0;
            let thread = GetWindowThreadProcessId(hwnd, &mut pid);
            if thread == 0 || pid == GetCurrentProcessId() {
                return None;
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let client = Self {
                hwnd,
                pid,
                thread,
                process,
            };
            if !is_desktop(process) || client.bounds().is_none() {
                return None;
            }
            Some(client)
        }
    }

    fn bounds(&self) -> Option<(RECT, u32)> {
        unsafe {
            let mut pid = 0;
            let mut status = 0;
            if GetWindowThreadProcessId(self.hwnd, &mut pid) != self.thread
                || pid != self.pid
                || GetExitCodeProcess(self.process, &mut status) == 0
                || status != STILL_ACTIVE as u32
                || !main_surface(self.hwnd)
            {
                return None;
            }
            let frame = frame(self.hwnd)?;
            let dpi = GetDpiForWindow(self.hwnd);
            let scale = dpi as f64 / 96.;
            // Omit small dialogs / assistant popovers without relying on titles.
            (dpi != 0
                && (frame.right - frame.left) as f64 >= 400. * scale
                && (frame.bottom - frame.top) as f64 >= 280. * scale)
                .then_some((frame, dpi))
        }
    }
}

fn find_client() -> Option<Client> {
    unsafe extern "system" fn visit(hwnd: HWND, state: LPARAM) -> i32 {
        if let Some(client) = Client::identify(hwnd) {
            // EnumWindows is synchronous. This stack slot outlives the callback.
            *(state as *mut Option<Client>) = Some(client);
            return 0;
        }
        1
    }
    let mut found: Option<Client> = None;
    unsafe {
        EnumWindows(Some(visit), (&mut found as *mut Option<Client>) as LPARAM);
    }
    found
}

// The window immediately preceding Codex is the one we must insert *after*.
// This puts the panel above the client but below unrelated apps, even when the
// client is visible in the background on another monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Order {
    Keep,
    AboveNormal,
    AbovePinned,
    After(HWND),
}

fn order(
    panel: HWND,
    previous: HWND,
    pinned: bool,
    pane_pinned: bool,
    previous_pinned: bool,
) -> Order {
    if previous == panel && pinned == pane_pinned {
        Order::Keep
    } else if !previous.is_null() && previous != panel && previous_pinned == pinned {
        Order::After(previous)
    } else if pinned {
        Order::AbovePinned
    } else {
        Order::AboveNormal
    }
}

fn is_pinned(hwnd: HWND) -> bool {
    !hwnd.is_null() && unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0 }
}

fn stack(panel: HWND, client: HWND) -> Order {
    if activation::protected(panel, client) {
        return Order::Keep;
    }
    let previous = unsafe { GetWindow(client, GW_HWNDPREV) };
    order(
        panel,
        previous,
        is_pinned(client),
        is_pinned(panel),
        is_pinned(previous),
    )
}

// Outside an owned-window handoff, normal placement follows the host's band.
unsafe fn position(
    panel: HWND,
    client: HWND,
    placement: Order,
    rect: RECT,
    mut flags: u32,
) -> bool {
    let after = match placement {
        Order::Keep => {
            flags |= SWP_NOZORDER;
            null_mut()
        }
        Order::AboveNormal if is_pinned(panel) => HWND_NOTOPMOST,
        Order::AboveNormal => HWND_TOP,
        Order::AbovePinned => HWND_TOPMOST,
        Order::After(prev) => {
            if IsWindow(prev) == 0 || is_pinned(prev) != is_pinned(client) {
                return false;
            }
            prev
        }
    };
    SetWindowPos(
        panel,
        after,
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top,
        flags,
    ) != 0
}

// A new foreground window can invalidate the previous insertion point between
// GetWindow and SetWindowPos. Re-read the stack once without hiding our pane.
unsafe fn arrange(panel: HWND, client: HWND, first: Order, rect: RECT, flags: u32) -> bool {
    position(panel, client, first, rect, flags)
        || (IsWindow(client) != 0 && position(panel, client, stack(panel, client), rect, flags))
}

pub struct Native {
    panel: HWND,
    client: Option<Client>,
    sampled_origin: (i32, i32),
    checked: Option<(usize, u32, Instant)>,
    lookup: Option<Instant>,
    avatar_held: bool,
    wake: HANDLE,
    duplicate: bool,
    tray: Tray,
    reader: geometry::Reader,
}

impl Native {
    pub fn new(handle: usize) -> Self {
        let panel = handle as HWND;
        unsafe {
            // Auto-reset, scoped to the interactive logon session. A second launch
            // wakes the running instance without sending any window messages to it.
            let event_name = wide("Local\\CodexPanes.Slint.Show.298B5C53");
            let wake = CreateEventW(null(), 0, 0, event_name.as_ptr());
            let duplicate = !wake.is_null() && GetLastError() == ERROR_ALREADY_EXISTS;
            if duplicate {
                SetEvent(wake);
            }
            if !panel.is_null() && pid(panel) == GetCurrentProcessId() {
                let style = GetWindowLongW(panel, GWL_EXSTYLE) as u32;
                SetWindowLongW(
                    panel,
                    GWL_EXSTYLE,
                    ((style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW) as i32,
                );
                SetWindowPos(
                    panel,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED
                        | SWP_HIDEWINDOW
                        | SWP_NOMOVE
                        | SWP_NOSIZE
                        | SWP_NOZORDER
                        | SWP_NOACTIVATE,
                );
            }
            Self {
                panel,
                client: None,
                sampled_origin: (0, 0),
                checked: None,
                lookup: None,
                avatar_held: false,
                wake,
                duplicate,
                tray: Tray::new(!duplicate),
                reader: geometry::Reader::default(),
            }
        }
    }

    pub fn autostart(&self) -> bool {
        super::startup::enabled()
    }

    pub fn set_autostart(&mut self, enable: bool) -> Result<(), String> {
        super::startup::set_enabled(enable)
    }

    /// User-initiated expansion, including a second invocation of the portable EXE.
    /// Never activate or restore a different process's window.
    pub fn reveal(&mut self) {
        self.checked = None;
        self.lookup = None;
        self.reader.reveal();
    }

    pub fn dialog_visible(&self) -> bool {
        self.reader.dialog_visible()
    }

    pub fn chat_area(&self, left: f32, top: f32, dpi: f64) {
        if let Some(client) = &self.client {
            activation::follow(self.panel, client, left, top, dpi);
        }
    }

    // Chat clicks normally use MA_NOACTIVATE. The rename field needs the keyboard.
    pub fn focus_editor(&self) {
        if let Some(client) = &self.client {
            unsafe {
                if GetForegroundWindow() == client.hwnd {
                    SetForegroundWindow(self.panel);
                }
            }
        }
    }

    fn select_client(&mut self, front: HWND) -> Option<()> {
        if self.client.as_ref().is_some_and(|c| c.bounds().is_none()) {
            self.client = None;
            self.checked = None;
            self.lookup = None;
            self.reader.reset();
            self.avatar_held = false;
        }
        // A foreground Codex window always wins, including a second window
        // belonging to the same process. Other apps do not cancel the binding.
        if self.client.as_ref().is_some_and(|c| c.hwnd == front) {
            return Some(());
        }
        let process = pid(front);
        let own = process == unsafe { GetCurrentProcessId() };
        let recently_checked = self.checked.is_some_and(|(w, p, time)| {
            w == front as usize && p == process && time.elapsed() < Duration::from_millis(750)
        });
        if !own && !recently_checked {
            if let Some(client) = Client::identify(front) {
                self.client = Some(client);
                self.checked = None;
                self.reader.reset();
                self.avatar_held = false;
                return Some(());
            }
            self.checked = Some((front as usize, process, Instant::now()));
        }
        if self.client.is_none() {
            if self
                .lookup
                .is_some_and(|time| time.elapsed() < Duration::from_millis(800))
            {
                return None;
            }
            self.lookup = Some(Instant::now());
            self.client = Some(find_client()?);
        }
        Some(())
    }

    pub fn sample(&mut self, saved_width: Option<f64>, scale: f64) -> Option<Host> {
        if self.duplicate || self.panel.is_null() {
            return None;
        }
        self.select_client(unsafe { GetForegroundWindow() })?;
        let client = self.client.as_ref()?;
        let (r, dots) = client.bounds()?;
        let dpi = dots as f64 / 96.;
        let request = geometry::Request::new(client.hwnd, client.pid, r, dots, saved_width);
        let viewport = self.reader.sample(request);
        // Suspend the whole overlay, not the user's expanded/collapsed choice.
        // A click within the viewer must not look like an account-menu click.
        if self.reader.dialog_visible() {
            self.avatar_held = false;
            return None;
        }
        let host = Host {
            x: r.left,
            y: r.top,
            width: (r.right - r.left) as u32,
            height: (r.bottom - r.top) as u32,
            dpi,
            titlebar: 32.0,
            viewport,
        };
        // Use the same boundary for the native account menu as for painting.
        // A compact tab's center is never a valid estimate of the footer.
        let (body, compact) = host.layout(false, saved_width, scale);
        let held = !compact && avatar_down(client.hwnd, r, dpi, body);
        if held && !self.avatar_held {
            let _ = COMMAND.compare_exchange(0, 4, Ordering::Relaxed, Ordering::Relaxed);
        }
        self.avatar_held = held;
        self.sampled_origin = (r.left, r.top);
        Some(host)
    }

    pub fn place(&mut self, x: i32, y: i32, w: u32, h: u32) {
        if self.panel.is_null() || pid(self.panel) != unsafe { GetCurrentProcessId() } {
            return;
        }
        let Some(client) = self.client.as_ref() else {
            self.hide();
            return;
        };
        let Some((r, _)) = client.bounds() else {
            self.hide();
            return;
        };
        // A live drag can move the host between sample() and place(). Translate
        // the measured offset instead of flashing the pane off and on every tick.
        let x = r
            .left
            .saturating_add(x.saturating_sub(self.sampled_origin.0));
        let y = r
            .top
            .saturating_add(y.saturating_sub(self.sampled_origin.1));
        if w == 0
            || h == 0
            || x < r.left
            || y < r.top
            || x as i64 + w as i64 > r.right as i64
            || y as i64 + h as i64 > r.bottom as i64
        {
            self.hide();
            return;
        }
        unsafe {
            // Restoring the desktop can unminimize the host but leave a tool
            // window iconic. Restore our own window only, without activation.
            if IsIconic(self.panel) != 0 {
                ShowWindow(self.panel, SW_SHOWNOACTIVATE);
            }
            let mut rect: RECT = zeroed();
            let fits = GetWindowRect(self.panel, &mut rect) != 0
                && rect.left == x
                && rect.top == y
                && rect.right - x == w as i32
                && rect.bottom - y == h as i32;
            let visible = IsWindowVisible(self.panel) != 0;
            let placement = stack(self.panel, client.hwnd);
            if fits && visible && placement == Order::Keep {
                return;
            }
            let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER;
            if !visible {
                flags |= SWP_SHOWWINDOW;
            }
            if fits {
                flags |= SWP_NOMOVE | SWP_NOSIZE;
            }
            let target = RECT {
                left: x,
                top: y,
                right: x + w as i32,
                bottom: y + h as i32,
            };
            if !arrange(self.panel, client.hwnd, placement, target, flags)
                && (!fits || client.bounds().is_none())
            {
                self.hide();
            }
        }
    }

    pub fn hide(&mut self) {
        activation::detach(self.panel);
        unsafe {
            if self.panel.is_null() || pid(self.panel) != GetCurrentProcessId() {
                return;
            }
            let pinned = is_pinned(self.panel);
            if !pinned && IsWindowVisible(self.panel) == 0 {
                return;
            }
            let mut flags =
                SWP_HIDEWINDOW | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOMOVE | SWP_NOSIZE;
            if !pinned {
                flags |= SWP_NOZORDER;
            }
            SetWindowPos(self.panel, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
        }
    }

    pub fn new_standalone(&self) -> Result<(), &'static str> {
        const RETRY: &str = "请在 ChatGPT 主窗口中重试，或按 Ctrl+Alt+O 新建独立会话。";
        let client = self.client.as_ref().ok_or(RETRY)?;
        if client.bounds().is_none() || self.dialog_visible() {
            return Err(RETRY);
        }
        let keys = standalone_input();
        // Only hand focus back from this pane to its own client. Never type
        // into another foreground window or combine with held modifiers.
        unsafe {
            if GetForegroundWindow() == self.panel {
                SetForegroundWindow(client.hwnd);
            }
            if GetForegroundWindow() != client.hwnd
                || client.bounds().is_none()
                || IsHungAppWindow(client.hwnd) != 0
                || [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_O]
                    .iter()
                    .any(|&vk| GetAsyncKeyState(i32::from(vk)) < 0)
                || GetForegroundWindow() != client.hwnd
            {
                return Err(RETRY);
            }
            let size = size_of::<INPUT>() as i32;
            let sent = SendInput(keys.len() as u32, keys.as_ptr(), size) as usize;
            if sent != keys.len() {
                // On partial delivery, release only keys we pressed.
                let held = sent.min(keys.len().saturating_sub(sent));
                if held > 0 {
                    SendInput(held as u32, keys[keys.len() - held..].as_ptr(), size);
                }
                return Err(RETRY);
            }
        }
        activation::restore_if_front(self.panel);
        Ok(())
    }

    pub fn open(&self, url: &str) -> bool {
        if !url.starts_with("codex://threads/") || url.chars().any(char::is_control) {
            return false;
        }
        activation::begin_open(self.panel);
        unsafe {
            let opened = ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide(url).as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            ) as isize
                > 32;
            if opened {
                activation::restore_if_front(self.panel);
            } else {
                activation::end_open(self.panel);
            }
            opened
        }
    }

    pub fn open_update(&self, url: &str) -> bool {
        if !crate::updates::allowed_link(url) {
            return false;
        }
        unsafe {
            ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide(url).as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            ) as isize
                > 32
        }
    }

    pub fn archive_cli(&self) -> Option<std::path::PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        let client = self.client.as_ref()?;
        client.bounds()?;
        let mut image = [0u16; 1024];
        let mut len = image.len() as u32;
        if !is_desktop(client.process)
            || unsafe {
                QueryFullProcessImageNameW(client.process, 0, image.as_mut_ptr(), &mut len)
            } == 0
        {
            return None;
        }
        let exe = std::path::PathBuf::from(std::ffi::OsString::from_wide(&image[..len as usize]));
        Some(exe.parent()?.join("resources").join("codex.exe"))
    }

    // ChatGPT can change its window appearance independently of both the
    // Windows default and config.toml. Query only the selected desktop client.
    pub fn window_dark(&self) -> Option<bool> {
        let client = self.client.as_ref()?;
        if pid(client.hwnd) != client.pid {
            return None;
        }
        Self::read_dark_mode(client.hwnd)
    }

    fn read_dark_mode(hwnd: HWND) -> Option<bool> {
        let mut dark = 0i32;
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                (&mut dark as *mut i32).cast(),
                size_of::<i32>() as u32,
            )
        };
        (hr >= 0).then_some(dark != 0)
    }

    pub fn system_dark(&self) -> bool {
        let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let mut light = 1u32;
        let mut size = 4;
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                wide("AppsUseLightTheme").as_ptr(),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut light as *mut u32).cast(),
                &mut size,
            ) == 0
                && light == 0
        }
    }

    pub fn action(&mut self) -> u8 {
        if self.duplicate {
            return 3;
        }
        if RESTARTED.swap(false, Ordering::Relaxed) {
            self.tray.install();
        }
        let action = COMMAND.swap(0, Ordering::Relaxed);
        if action != 0 {
            return action;
        }
        if !self.wake.is_null() && unsafe { WaitForSingleObject(self.wake, 0) } == WAIT_OBJECT_0 {
            1
        } else {
            0
        }
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        activation::detach(self.panel);
        if !self.wake.is_null() {
            unsafe {
                CloseHandle(self.wake);
            }
        }
    }
}

// A separate, invisible window receives only notification-area messages. This
// keeps the Slint/winit event procedure untouched, including on Explorer restart.
const TRAY_MESSAGE: u32 = WM_APP + 144;
static COMMAND: AtomicU8 = AtomicU8::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static RESTARTED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn tray_message(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg != 0 && msg == TASKBAR_CREATED.load(Ordering::Relaxed) {
        RESTARTED.store(true, Ordering::Relaxed);
        return 0;
    }
    if msg != TRAY_MESSAGE {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    match l as u32 {
        WM_LBUTTONUP => COMMAND.store(1, Ordering::Relaxed),
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return 0;
            }
            AppendMenuW(menu, MF_STRING, 1, wide("显示分栏").as_ptr());
            AppendMenuW(menu, MF_STRING, 2, wide("收起或展开分栏").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, 3, wide("退出 Codex Panes").as_ptr());
            let mut pt: POINT = zeroed();
            if GetCursorPos(&mut pt) != 0 {
                SetForegroundWindow(hwnd);
                let choice = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    null(),
                );
                if (1..=3).contains(&choice) {
                    COMMAND.store(choice as u8, Ordering::Relaxed);
                }
                PostMessageW(hwnd, WM_NULL, 0, 0);
            }
            DestroyMenu(menu);
        }
        _ => {}
    }
    0
}

struct Tray {
    hwnd: HWND,
    icon: HICON,
}

impl Tray {
    fn new(enabled: bool) -> Self {
        let mut tray = Self {
            hwnd: null_mut(),
            icon: null_mut(),
        };
        if !enabled {
            return tray;
        }
        unsafe {
            let class = wide("CodexPanes.Slint.Tray");
            let instance = GetModuleHandleW(null());
            let mut wc: WNDCLASSW = zeroed();
            wc.hInstance = instance;
            wc.lpszClassName = class.as_ptr();
            wc.lpfnWndProc = Some(tray_message);
            RegisterClassW(&wc);
            TASKBAR_CREATED.store(
                RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
                Ordering::Relaxed,
            );
            tray.hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if tray.hwnd.is_null() {
                return tray;
            }
            // A high-contrast split-pane glyph. CreateIcon uses bottom-up BGRA.
            let mut pixels = [0xff2563ebu32; 32 * 32];
            for y in 6..26 {
                for x in 4..28 {
                    if !(8..24).contains(&y) || !(6..26).contains(&x) || (12..14).contains(&x) {
                        pixels[y * 32 + x] = 0xffffffff;
                    }
                }
            }
            tray.icon = CreateIcon(
                instance,
                32,
                32,
                1,
                32,
                [0u8; 128].as_ptr(),
                pixels.as_ptr().cast(),
            );
        }
        tray.install();
        tray
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut data: NOTIFYICONDATAW = unsafe { zeroed() };
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.hwnd;
        data.uID = 1;
        data.uCallbackMessage = TRAY_MESSAGE;
        data.uFlags = NIF_MESSAGE | NIF_TIP | NIF_ICON;
        data.hIcon = self.icon;
        let tip = wide("Codex Panes · 项目与会话");
        data.szTip[..tip.len()].copy_from_slice(&tip);
        data
    }

    fn install(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                Shell_NotifyIconW(NIM_ADD, &self.data());
            }
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() {
                Shell_NotifyIconW(NIM_DELETE, &self.data());
                DestroyWindow(self.hwnd);
            }
            if !self.icon.is_null() {
                DestroyIcon(self.icon);
            }
        }
    }
}

// All COM interfaces stay on a single MTA thread. Request only structural
// properties, bounds, and presence of a scrolling pattern; no names, values,
// focus changes, invocation or scrolling. The UI thread never waits for UIA.
mod geometry {
    use super::{pid, Duration, Instant, Viewport};
    use ::windows::{
        core::Interface,
        Win32::{
            Foundation::{HWND, RECT},
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
                COINIT_MULTITHREADED,
            },
            UI::Accessibility::*,
        },
    };
    use std::sync::mpsc::{self, Receiver, SyncSender};

    #[derive(Clone, Copy)]
    pub(super) struct Request {
        handle: usize,
        pid: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        dpi: f64,
        hint: Option<f64>,
        when: Instant,
    }

    impl Request {
        pub(super) fn new(
            hwnd: super::HWND,
            pid: u32,
            r: super::RECT,
            dots: u32,
            hint: Option<f64>,
        ) -> Self {
            Self {
                handle: hwnd as usize,
                pid,
                x: r.left,
                y: r.top,
                w: r.right - r.left,
                h: r.bottom - r.top,
                dpi: dots as f64 / 96.0,
                hint: hint.filter(|n| (160.0..=1600.0).contains(n)),
                when: Instant::now(),
            }
        }

        fn same_size(self, other: Self) -> bool {
            self.handle == other.handle
                && self.pid == other.pid
                && self.w == other.w
                && self.h == other.h
                && self.dpi == other.dpi
                // A busy settings database can omit the hint for a poll.
                && (self.hint.is_none() || other.hint.is_none() || self.hint == other.hint)
        }

        // Clip before comparing fractions. Coordinates can be negative on a
        // secondary monitor. A full-height settings rail or an ordinary popup
        // cannot qualify simply by having a dialog role.
        fn covers_client(self, r: RECT) -> bool {
            let x = |p| (p as f64 - self.x as f64) / self.w as f64;
            let y = |p| (p as f64 - self.y as f64) / self.h as f64;
            let (l, t, right, bottom) = (x(r.left), y(r.top), x(r.right), y(r.bottom));
            l <= 0.20
                && right >= 0.80
                && t <= 0.24
                && bottom >= 0.76
                && right.min(1.) - l.max(0.) >= 0.66
                && bottom.min(1.) - t.max(0.) >= 0.58
        }

        fn fills_client(self, r: RECT) -> bool {
            // Only a virtual Window *inside* the web document qualifies for
            // the legacy provider fallback. Ordinary top-level windows don't.
            let x = self.w / 12;
            let y = self.h / 9;
            r.left <= self.x + x
                && r.right >= self.x + self.w - x
                && r.top <= self.y + y
                && r.bottom >= self.y + self.h - y
        }

        // Chromium omits ScrollPattern when all items fit. The sidebar body
        // still ends at a fixed footer, which is a sibling of the navigation
        // landmark. Require matching edges so a chat row or dialog can't
        // masquerade as the footer. All coordinates are physical pixels.
        fn docked(self, nav: RECT, mut body: RECT, footer: RECT) -> Option<Reading> {
            let near = |a: i32, b: i32| a.abs_diff(b) as f64 <= 4. * self.dpi;
            let aligned = |r: RECT| near(nav.left, r.left) && near(nav.right, r.right);
            let bottom = self.y + self.h;
            let margin = (bottom as f64 - footer.top as f64) / self.dpi;
            if !aligned(footer)
                || !aligned(body)
                || !near(footer.bottom, bottom)
                || !(32.0..=190.0).contains(&margin)
                || !near(nav.bottom, footer.top)
                || !near(body.bottom, nav.bottom)
                || body.top as f64 - (nav.top as f64) < 16. * self.dpi
            {
                return None;
            }
            // UIA rounds the two rectangles independently, so they can
            // overlap by a physical pixel at e.g. 125% display scaling.
            body.bottom = body.bottom.min(nav.bottom).min(footer.top);
            self.viewport(body, true)
        }

        fn viewport(self, r: RECT, navigation: bool) -> Option<Reading> {
            let left = r.left.saturating_sub(self.x);
            let top = r.top.saturating_sub(self.y);
            let bottom = (self.y + self.h).saturating_sub(r.bottom);
            let w = r.right.saturating_sub(r.left);
            let h = r.bottom.saturating_sub(r.top);
            let logical = w as f64 / self.dpi;
            if !(-2.0..=8.0).contains(&(left as f64 / self.dpi))
                || !(36.0..=330.0).contains(&(top as f64 / self.dpi))
                || !(18.0..=190.0).contains(&(bottom as f64 / self.dpi))
                || h as f64 / self.dpi < 128.0
                || logical < 150.0
                || r.right > self.x + self.w - (100.0 * self.dpi) as i32
            {
                return None;
            }
            if !navigation {
                // On clients without a navigation landmark use conservative
                // geometry, never a guessed scroll region in the conversation.
                if let Some(hint) = self.hint {
                    if (logical - hint).abs() > 36.0f64.max(hint * 0.25) {
                        return None;
                    }
                } else if logical > 720.0 || w as f64 > self.w as f64 * 0.68 {
                    return None;
                }
            }
            Some(Reading::Measured(left.max(0), top, w as u32, h as u32))
        }
    }

    #[derive(Clone, Copy)]
    enum Reading {
        Unavailable,
        Hidden,
        Measured(i32, i32, u32, u32),
    }

    // A preview is transient and orthogonal to the sidebar's visibility. Keep
    // the last layout intact until layout sampling resumes after the preview.
    #[derive(Clone, Copy)]
    enum Inspection {
        Dialog,
        Clear(Option<Reading>),
        Unknown,
    }

    #[derive(Default)]
    struct Preview {
        last: Option<Request>,
        closing: bool,
    }

    impl Preview {
        fn visible_at(&self, now: Instant) -> bool {
            self.last.is_some_and(|last| {
                now.saturating_duration_since(last.when) < Duration::from_millis(700)
            })
        }

        fn update(&mut self, source: Request, result: Inspection) {
            match result {
                Inspection::Dialog => {
                    self.last = Some(source);
                    self.closing = false;
                }
                // Ignore a single transient miss when Chromium rebuilds its
                // accessibility tree, but never wait forever on a failed provider.
                Inspection::Clear(_) if self.last.is_some() => {
                    if self.closing {
                        self.last = None;
                    }
                    self.closing = true;
                }
                _ => {}
            }
        }

        fn retain_for(&mut self, next: Request) {
            if let Some(last) = self.last {
                if last.pid != next.pid || last.handle != next.handle {
                    *self = Self::default();
                } else {
                    // A resize (including entering full screen) invalidates the
                    // sidebar bounds but must not flash a pane over a viewer.
                    // Do not extend the lifetime of an old positive reading.
                    self.last = Some(Request {
                        when: last.when,
                        ..next
                    });
                }
            }
        }
    }

    struct Worker {
        send: SyncSender<(Request, bool)>,
        receive: Receiver<(Request, Inspection)>,
    }

    impl Worker {
        fn start() -> Option<Self> {
            let (send, requests) = mpsc::sync_channel::<(Request, bool)>(1);
            let (responses, receive) = mpsc::channel();
            std::thread::Builder::new()
                .name("sidebar-bounds".into())
                .spawn(move || unsafe {
                    if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                        return;
                    }
                    if let Ok(client) = CoCreateInstance::<_, IUIAutomation2>(
                        &CUIAutomation8,
                        None,
                        CLSCTX_INPROC_SERVER,
                    ) {
                        let _ = client.SetConnectionTimeout(120);
                        let _ = client.SetTransactionTimeout(140);
                        while let Ok((req, layout)) = requests.recv() {
                            let answer =
                                inspect(&client, req, layout).unwrap_or(Inspection::Unknown);
                            if responses.send((req, answer)).is_err() {
                                break;
                            }
                        }
                    }
                    CoUninitialize();
                })
                .ok()?;
            Some(Self { send, receive })
        }
    }

    #[derive(Default)]
    pub(super) struct Reader {
        worker: Option<Worker>,
        outstanding: bool,
        last: Option<(Request, Reading)>,
        next: Option<Instant>,
        next_layout: Option<Instant>,
        preview: Preview,
        foreground: bool,
        reset_at: Option<Instant>,
        saw_sidebar: bool,
        consecutive_hidden: u8,
    }

    impl Reader {
        pub(super) fn reset(&mut self) {
            self.last = None;
            self.next = None;
            self.next_layout = None;
            self.preview = Preview::default();
            self.reset_at = Some(Instant::now());
            self.saw_sidebar = false;
            self.consecutive_hidden = 0;
        }

        pub(super) fn dialog_visible(&self) -> bool {
            self.preview.visible_at(Instant::now())
        }

        pub(super) fn reveal(&mut self) {
            let preview = std::mem::take(&mut self.preview);
            self.reset();
            self.preview = preview;
        }

        fn record(&mut self, mut source: Request, reading: Reading) {
            match reading {
                Reading::Measured(..) => {
                    self.saw_sidebar = true;
                    self.consecutive_hidden = 0;
                }
                Reading::Hidden if self.saw_sidebar => {
                    self.consecutive_hidden = self.consecutive_hidden.saturating_add(1);
                    if self.consecutive_hidden < 2 {
                        return;
                    }
                }
                _ => {
                    // Chromium can rebuild the navigation tree on a chat change.
                    // Keep the last confirmed layout and its original timestamp.
                    if self.consecutive_hidden < 2 {
                        self.consecutive_hidden = 0;
                    }
                    return;
                }
            }
            if source.hint.is_none() {
                source.hint = self.last.and_then(|(old, _)| old.hint);
            }
            self.last = Some((source, reading));
        }

        fn cached(&self, request: Request) -> Option<Viewport> {
            let (old, reading) = self.last?;
            if !old.same_size(request)
                || request.when.saturating_duration_since(old.when) >= Duration::from_millis(1200)
            {
                return None;
            }
            match reading {
                Reading::Measured(dx, dy, width, height) => Some(Viewport {
                    x: request.x + dx,
                    y: request.y + dy,
                    width,
                    height,
                }),
                // A main landmark alone can describe the entire Chromium shell.
                // Require a real transition and two independent samples. Return
                // a small viewport so Host::layout keeps the recovery tab alive.
                Reading::Hidden if self.consecutive_hidden >= 2 => Some(Viewport {
                    x: request.x,
                    y: request.y,
                    width: (38. * request.dpi).round() as u32,
                    height: (58. * request.dpi).round() as u32,
                }),
                _ => None,
            }
        }

        fn retry_layout(&self, request: Request, result: Inspection) -> bool {
            let missed = match result {
                Inspection::Unknown | Inspection::Clear(Some(Reading::Unavailable)) => true,
                Inspection::Clear(Some(Reading::Hidden)) => self.consecutive_hidden == 1,
                _ => false,
            };
            missed && !self.preview.visible_at(request.when) && self.cached(request).is_some()
        }

        pub(super) fn sample(&mut self, request: Request) -> Option<Viewport> {
            let now = request.when;
            let active = unsafe { super::GetForegroundWindow() } as usize == request.handle;
            if self.last.is_some_and(|(old, _)| !request.same_size(old))
                || self.preview.last.is_some_and(|old| !request.same_size(old))
            {
                let mut preview = std::mem::take(&mut self.preview);
                preview.retain_for(request);
                self.reset();
                self.reset_at = Some(now);
                self.preview = preview;
            }
            if self.worker.is_none() && self.next.is_none_or(|t| now >= t) {
                self.worker = Worker::start();
                if self.worker.is_none() {
                    self.next = Some(now + Duration::from_secs(30));
                }
            }
            if let Ok((source, result)) = self.worker.as_ref()?.receive.try_recv() {
                self.outstanding = false;
                if request.same_size(source)
                    && source.when.elapsed() < Duration::from_millis(650)
                    && self.reset_at.is_none_or(|at| source.when >= at)
                {
                    self.preview.update(source, result);
                    if let Inspection::Clear(Some(reading)) = result {
                        if !self.dialog_visible() {
                            self.record(source, reading);
                            let delay = if matches!(reading, Reading::Unavailable) {
                                1250
                            } else {
                                320
                            };
                            self.next_layout = Some(now + Duration::from_millis(delay));
                        }
                    }
                    let delay = if self.dialog_visible() {
                        if active {
                            80
                        } else {
                            260
                        }
                    } else if matches!(result, Inspection::Unknown) {
                        450
                    } else if active {
                        110
                    } else {
                        800
                    };
                    self.next = Some(source.when + Duration::from_millis(delay));
                    if self.retry_layout(request, result) {
                        // Schedule the layout scan and its worker wake-up together,
                        // even if the click briefly moved focus to the panel.
                        let retry = now + Duration::from_millis(120);
                        self.next_layout = Some(retry);
                        self.next = Some(retry);
                    }
                } else {
                    self.next = Some(now + Duration::from_millis(100));
                }
            }
            if active && !self.foreground {
                self.next = None;
            }
            self.foreground = active;
            if !self.outstanding && self.next.is_none_or(|t| now >= t) {
                let layout = self.dialog_visible() || self.next_layout.is_none_or(|t| now >= t);
                self.outstanding = self
                    .worker
                    .as_ref()?
                    .send
                    .try_send((request, layout))
                    .is_ok();
                self.next = Some(now + Duration::from_secs(5));
            }
            self.cached(request)
        }
    }

    struct Scan {
        walker: IUIAutomationTreeWalker,
        cache: IUIAutomationCacheRequest,
        request: Request,
        remaining: u8,
        main_at_left: bool,
        saw_navigation: bool,
    }

    unsafe fn inspect(client: &IUIAutomation2, req: Request, layout: bool) -> Option<Inspection> {
        if req.when.elapsed() > Duration::from_millis(250)
            || pid(req.handle as super::HWND) != req.pid
        {
            return None;
        }
        let root = client.ElementFromHandle(HWND(req.handle as *mut _)).ok()?;
        let cache = client.CreateCacheRequest().ok()?;
        for prop in [
            UIA_BoundingRectanglePropertyId,
            UIA_ControlTypePropertyId,
            UIA_IsOffscreenPropertyId,
            UIA_AriaRolePropertyId,
            UIA_NativeWindowHandlePropertyId,
        ] {
            cache.AddProperty(prop).ok()?;
        }
        // Older Windows providers may not implement IUIAutomationElement9.
        // Retain the ARIA and native modal-window paths on those versions.
        let _ = cache.AddProperty(UIA_IsDialogPropertyId);
        let _ = cache.AddPattern(UIA_WindowPatternId);
        let _ = cache.AddProperty(UIA_WindowIsModalPropertyId);
        if layout {
            cache.AddProperty(UIA_LandmarkTypePropertyId).ok()?;
            cache.AddPattern(UIA_ScrollPatternId).ok()?;
        }
        let mut scan = Scan {
            walker: client.RawViewWalker().ok()?,
            cache,
            request: req,
            remaining: 76,
            main_at_left: false,
            saw_navigation: false,
        };
        if scan.has_dialog(&root) {
            return Some(Inspection::Dialog);
        }
        if !layout {
            return Some(Inspection::Clear(None));
        }
        let reading = scan.visit(&root, 0, false).or_else(|| {
            (scan.main_at_left && !scan.saw_navigation && !scan.expired())
                .then_some(Reading::Hidden)
        });
        Some(Inspection::Clear(Some(
            reading.unwrap_or(Reading::Unavailable),
        )))
    }

    fn dialog_role(role: &str) -> bool {
        role.split_ascii_whitespace().any(|token| {
            token.eq_ignore_ascii_case("dialog") || token.eq_ignore_ascii_case("alertdialog")
        })
    }

    impl Scan {
        unsafe fn is_dialog(
            &self,
            node: &IUIAutomationElement,
            kind: UIA_CONTROLTYPE_ID,
            bounds: RECT,
            in_document: bool,
        ) -> bool {
            let role = node.CachedAriaRole().ok();
            if role
                .as_ref()
                .is_some_and(|role| dialog_role(&role.to_string()))
                || node
                    .cast::<IUIAutomationElement9>()
                    .and_then(|e| e.CachedIsDialog())
                    .is_ok_and(|b| b.as_bool())
            {
                return true;
            }
            if kind != UIA_WindowControlTypeId {
                return false;
            }
            if node
                .GetCachedPatternAs::<IUIAutomationWindowPattern>(UIA_WindowPatternId)
                .and_then(|p| p.CachedIsModal())
                .is_ok_and(|b| b.as_bool())
            {
                return true;
            }
            in_document
                && self.request.fills_client(bounds)
                && role.is_some_and(|role| role.is_empty())
                && node
                    .CachedNativeWindowHandle()
                    .is_ok_and(|handle| handle.0.is_null())
        }

        // Chromium portals often follow the document's normal content. Probe
        // broad containers last-child first, breadth-first, before searching
        // the sidebar. Neither a sidebar match nor its left-edge filter can
        // obscure a modal in another branch. Never search the whole desktop.
        unsafe fn has_dialog(&self, root: &IUIAutomationElement) -> bool {
            let mut queue = std::collections::VecDeque::from([(root.clone(), 0u8, false)]);
            let mut budget = 56;
            while let Some((parent, depth, in_document)) = queue.pop_front() {
                if budget == 0 || self.request.when.elapsed() >= Duration::from_millis(95) {
                    break;
                }
                let mut next = self
                    .walker
                    .GetLastChildElementBuildCache(&parent, &self.cache);
                for _ in 0..16 {
                    let Ok(child) = next else {
                        break;
                    };
                    budget -= 1;
                    if let (Ok(bounds), Ok(kind), Ok(offscreen)) = (
                        child.CachedBoundingRectangle(),
                        child.CachedControlType(),
                        child.CachedIsOffscreen(),
                    ) {
                        let large = self.request.covers_client(bounds);
                        if !offscreen.as_bool()
                            && large
                            && self.is_dialog(&child, kind, bounds, in_document)
                        {
                            return true;
                        }
                        // Some accessibility wrappers around a fixed-position
                        // portal have no bounds. They cannot themselves hide us.
                        let empty = bounds.right <= bounds.left || bounds.bottom <= bounds.top;
                        if depth < 24
                            && (large || empty)
                            && [
                                UIA_GroupControlTypeId,
                                UIA_DocumentControlTypeId,
                                UIA_PaneControlTypeId,
                                UIA_WindowControlTypeId,
                                UIA_CustomControlTypeId,
                                UIA_TabControlTypeId,
                            ]
                            .contains(&kind)
                        {
                            queue.push_back((
                                child.clone(),
                                depth + 1,
                                in_document || kind == UIA_DocumentControlTypeId,
                            ));
                        }
                    }
                    if budget == 0 || self.request.when.elapsed() >= Duration::from_millis(95) {
                        break;
                    }
                    next = self
                        .walker
                        .GetPreviousSiblingElementBuildCache(&child, &self.cache);
                }
            }
            false
        }

        fn expired(&self) -> bool {
            self.remaining == 0 || self.request.when.elapsed() > Duration::from_millis(260)
        }

        unsafe fn docked_sidebar(
            &mut self,
            node: &IUIAutomationElement,
            nav: RECT,
        ) -> Option<Reading> {
            if self.expired() || self.remaining < 2 {
                return None;
            }
            self.remaining -= 2;
            let footer = self
                .walker
                .GetNextSiblingElementBuildCache(node, &self.cache)
                .ok()?;
            if footer.CachedIsOffscreen().ok()?.as_bool() {
                return None;
            }
            let bounds = footer.CachedBoundingRectangle().ok()?;
            let body = self
                .walker
                .GetLastChildElementBuildCache(node, &self.cache)
                .ok()?;
            if body.CachedIsOffscreen().ok()?.as_bool() {
                return None;
            }
            self.request
                .docked(nav, body.CachedBoundingRectangle().ok()?, bounds)
        }

        unsafe fn visit(
            &mut self,
            node: &IUIAutomationElement,
            depth: u8,
            navigation: bool,
        ) -> Option<Reading> {
            if depth >= 28 || self.expired() {
                return None;
            }
            let mut child = self
                .walker
                .GetFirstChildElementBuildCache(node, &self.cache)
                .ok()?;
            for _ in 0..16 {
                if self.expired() {
                    break;
                }
                self.remaining -= 1;
                if let Some(found) = self.test(&child, depth, navigation) {
                    return Some(found);
                }
                if self.expired() {
                    break;
                }
                child = self
                    .walker
                    .GetNextSiblingElementBuildCache(&child, &self.cache)
                    .ok()?;
            }
            None
        }

        unsafe fn test(
            &mut self,
            node: &IUIAutomationElement,
            depth: u8,
            navigation: bool,
        ) -> Option<Reading> {
            let req = self.request;
            let bounds = node.CachedBoundingRectangle().ok()?;
            let offset = (bounds.left as f64 - req.x as f64).abs() / req.dpi;
            let w = bounds.right.saturating_sub(bounds.left);
            let h = bounds.bottom.saturating_sub(bounds.top);
            if offset > 13.0
                || w as f64 / req.dpi < 145.0
                || h as f64 / req.dpi < 120.0
                || node.CachedIsOffscreen().ok()?.as_bool()
            {
                return None;
            }
            let role = node
                .cast::<IUIAutomationElement5>()
                .ok()
                .and_then(|e| e.CachedLandmarkType().ok());
            if !navigation
                && role == Some(UIA_MainLandmarkTypeId)
                && offset <= 4.0
                && w >= req.w * 4 / 5
                && h >= req.h / 2
                && bounds.top as f64 > req.y as f64 + 18. * req.dpi
            {
                self.main_at_left = true;
                // Some clients nest their navigation inside this landmark.
                // A real nested viewport always wins over the visibility hint.
            }
            let navigation = navigation || role == Some(UIA_NavigationLandmarkTypeId);
            self.saw_navigation |= navigation;
            if role == Some(UIA_NavigationLandmarkTypeId) {
                if let Some(viewport) = self.docked_sidebar(node, bounds) {
                    return Some(viewport);
                }
            }
            let kind = node.CachedControlType().ok()?;
            if ![
                UIA_PaneControlTypeId,
                UIA_GroupControlTypeId,
                UIA_CustomControlTypeId,
                UIA_ListControlTypeId,
                UIA_TreeControlTypeId,
                UIA_DocumentControlTypeId,
                UIA_WindowControlTypeId,
                UIA_TabControlTypeId,
            ]
            .contains(&kind)
            {
                return None;
            }
            if kind != UIA_DocumentControlTypeId
                && node.GetCachedPattern(UIA_ScrollPatternId).is_ok()
            {
                if let Some(found) = req.viewport(bounds, navigation) {
                    return Some(found);
                }
            }
            self.visit(node, depth + 1, navigation)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn dialog_request() -> Request {
            Request {
                handle: 7,
                pid: 11,
                x: -1800,
                y: -120,
                w: 1600,
                h: 1000,
                dpi: 1.5,
                hint: Some(320.),
                when: Instant::now(),
            }
        }

        #[test]
        fn preview_requires_a_large_centered_dialog_not_a_menu_or_side_panel() {
            assert!(dialog_role("dialog"));
            assert!(dialog_role("  ALERTDIALOG "));
            assert!(!dialog_role("document"));
            assert!(!dialog_role("dialog-trigger"));
            let request = dialog_request();
            let full = RECT {
                left: -1800,
                top: -120,
                right: -200,
                bottom: 880,
            };
            assert!(request.covers_client(full));
            assert!(request.fills_client(full));
            assert!(!request.fills_client(RECT {
                left: -1620,
                top: 0,
                right: -380,
                bottom: 760
            }));
            assert!(request.covers_client(RECT {
                left: -1620,
                top: 0,
                right: -380,
                bottom: 760
            }));
            assert!(!request.covers_client(RECT {
                left: -1270,
                top: 100,
                right: -730,
                bottom: 670
            }));
            assert!(!request.covers_client(RECT {
                left: -1200,
                ..full
            }));
            assert!(!request.covers_client(RECT {
                right: -1450,
                ..full
            }));
            assert!(!request.covers_client(RECT { top: 580, ..full }));
            assert!(!request.covers_client(RECT {
                left: 0,
                right: 1600,
                ..full
            }));
        }

        #[test]
        fn preview_temporarily_suspends_both_open_and_collapsed_layouts() {
            let req = dialog_request();
            for folded in [false, true] {
                let mut reader = Reader::default();
                reader.record(req, Reading::Measured(1, 188, 480, 696));
                if folded {
                    reader.record(req, Reading::Hidden);
                    reader.record(req, Reading::Hidden);
                }
                let before = reader.cached(req).unwrap();
                reader.preview.update(req, Inspection::Dialog);
                assert!(reader.preview.visible_at(req.when));
                reader.preview.update(req, Inspection::Clear(None));
                assert!(
                    reader.preview.visible_at(req.when),
                    "one miss should not flash the pane"
                );
                reader.preview.update(req, Inspection::Dialog);
                reader.preview.update(req, Inspection::Clear(None));
                assert!(reader.preview.visible_at(req.when));
                reader.preview.update(req, Inspection::Clear(None));
                assert!(!reader.preview.visible_at(req.when));
                let after = reader.cached(req).unwrap();
                assert_eq!(
                    (before.x, before.y, before.width, before.height),
                    (after.x, after.y, after.width, after.height)
                );
            }
        }

        #[test]
        fn missing_uia_or_a_different_window_does_not_leave_an_invisible_overlay() {
            let req = dialog_request();
            let mut state = Preview::default();
            state.update(req, Inspection::Unknown);
            assert!(!state.visible_at(req.when));
            state.update(req, Inspection::Dialog);
            let later = req.when + Duration::from_millis(400);
            state.retain_for(Request {
                w: 2100,
                dpi: 2.,
                when: later,
                ..req
            });
            assert!(state.visible_at(later));
            state.update(req, Inspection::Unknown);
            assert!(!state.visible_at(req.when + Duration::from_millis(750)));
            state.retain_for(Request { handle: 8, ..req });
            assert!(state.last.is_none());
            let mut reader = Reader::default();
            reader.preview.update(req, Inspection::Dialog);
            reader.reveal();
            assert!(
                reader.preview.visible_at(req.when),
                "a second launch cannot cover a preview"
            );
            reader.reset();
            assert!(
                !reader.preview.visible_at(req.when),
                "a different host must not stay hidden"
            );
        }

        #[test]
        fn navigation_gaps_keep_the_measured_layout_without_renewing_it() {
            let first = dialog_request();
            let at = |ms| Request {
                when: first.when + Duration::from_millis(ms),
                ..first
            };
            let mut reader = Reader::default();
            reader.record(first, Reading::Measured(1, 188, 480, 696));
            let original = reader.cached(first).unwrap();
            let miss = Inspection::Clear(Some(Reading::Unavailable));
            reader.record(at(350), Reading::Unavailable);
            assert_eq!(reader.cached(at(350)), Some(original));
            assert!(reader.retry_layout(at(350), miss));
            assert!(reader.retry_layout(at(450), Inspection::Unknown));
            reader.record(at(550), Reading::Hidden);
            assert!(reader.retry_layout(at(550), Inspection::Clear(Some(Reading::Hidden))));
            reader.record(at(700), Reading::Unavailable);
            reader.record(at(900), Reading::Hidden);
            assert_eq!(reader.cached(at(1199)), Some(original));
            assert!(reader.cached(at(1200)).is_none());
            assert!(!reader.retry_layout(at(1200), miss));
            reader.record(at(1250), Reading::Measured(1, 190, 492, 688));
            assert_eq!(reader.cached(at(1250)).unwrap().width, 492);
        }

        #[test]
        fn missing_hint_does_not_invalidate_geometry_or_mask_a_real_change() {
            let first = dialog_request();
            let no_hint = Request {
                hint: None,
                ..first
            };
            let mut reader = Reader::default();
            reader.record(first, Reading::Measured(1, 188, 480, 696));
            let original = reader.cached(first).unwrap();
            assert_eq!(reader.cached(no_hint), Some(original));
            reader.record(no_hint, Reading::Measured(1, 188, 480, 696));
            assert_eq!(reader.cached(first), Some(original));
            assert!(reader
                .cached(Request {
                    hint: Some(420.),
                    ..first
                })
                .is_none());
            assert!(reader.cached(Request { w: 1601, ..no_hint }).is_none());
            assert!(reader.cached(Request { dpi: 2., ..no_hint }).is_none());
            assert!(reader
                .cached(Request {
                    handle: 8,
                    ..no_hint
                })
                .is_none());
        }

        #[test]
        fn confirmed_tab_survives_a_miss_but_a_preview_suppresses_fast_retries() {
            let req = dialog_request();
            let mut reader = Reader::default();
            reader.record(req, Reading::Measured(1, 188, 480, 696));
            reader.record(req, Reading::Hidden);
            reader.record(req, Reading::Hidden);
            let tab = reader.cached(req).unwrap();
            assert_eq!((tab.width, tab.height), (57, 87));
            assert!(!reader.retry_layout(req, Inspection::Clear(Some(Reading::Hidden))));
            reader.record(req, Reading::Unavailable);
            assert_eq!(reader.cached(req), Some(tab));
            reader.preview.update(req, Inspection::Dialog);
            assert!(!reader.retry_layout(req, Inspection::Unknown));
            assert!(reader.preview.visible_at(req.when));
        }

        #[test]
        fn a_main_landmark_does_not_lose_the_panel_or_the_recovery_tab() {
            let request = Request {
                handle: 1,
                pid: 7,
                x: -1200,
                y: 10,
                w: 1150,
                h: 780,
                dpi: 1.25,
                hint: None,
                when: Instant::now(),
            };
            let mut reader = Reader::default();
            reader.record(request, Reading::Hidden);
            reader.record(request, Reading::Hidden);
            assert!(
                reader.cached(request).is_none(),
                "ambiguous tree uses fallback"
            );
            reader.record(request, Reading::Measured(0, 166, 405, 530));
            let moved = reader
                .cached(Request {
                    x: -985,
                    y: -15,
                    ..request
                })
                .unwrap();
            assert_eq!((moved.x, moved.y, moved.width), (-985, 151, 405));
            reader.record(request, Reading::Hidden);
            assert_eq!(
                reader.cached(request).unwrap().width,
                405,
                "a transient reading keeps the confirmed viewport"
            );
            reader.record(request, Reading::Hidden);
            let tab = reader.cached(request).unwrap();
            assert_eq!((tab.width, tab.height), (48, 73));
            assert!(reader.cached(Request { pid: 8, ..request }).is_none());
            assert!(reader
                .cached(Request {
                    dpi: 1.75,
                    ..request
                })
                .is_none());
            reader.reset();
            reader.record(request, Reading::Hidden);
            reader.record(request, Reading::Hidden);
            assert!(
                reader.cached(request).is_none(),
                "explicit reveal or rebind clears hidden state"
            );
        }

        #[test]
        fn account_and_invite_rows_bound_the_list_even_without_a_scroll_pattern() {
            let req = Request {
                x: -2560,
                y: 0,
                w: 2560,
                h: 1390,
                dpi: 1.25,
                hint: Some(447.),
                ..dialog_request()
            };
            let nav = RECT {
                left: -2560,
                right: -2001,
                top: 45,
                bottom: 1273,
            };
            let body = RECT { top: 188, ..nav };
            let footer = RECT {
                top: 1272,
                bottom: 1390,
                ..nav
            };
            // UIA reports a one-pixel overlap between two adjacent groups.
            let measured = req.docked(nav, body, footer).unwrap();
            assert!(matches!(measured, Reading::Measured(0, 188, 559, 1084)));
            let mut reader = Reader::default();
            reader.record(req, measured);
            let view = reader
                .cached(Request {
                    x: 80,
                    y: 32,
                    ..req
                })
                .unwrap();
            assert_eq!(view.y + view.height as i32, 32 + 1272);
            // If the second row disappears, use the entire newly available area.
            let single = RECT {
                top: 1332,
                ..footer
            };
            assert!(matches!(
                req.docked(
                    RECT {
                        bottom: 1332,
                        ..nav
                    },
                    RECT {
                        bottom: 1332,
                        ..body
                    },
                    single
                ),
                Some(Reading::Measured(0, 188, 559, 1144))
            ));
            assert!(req
                .docked(
                    nav,
                    body,
                    RECT {
                        left: -2350,
                        ..footer
                    }
                )
                .is_none());
            assert!(req
                .docked(
                    nav,
                    body,
                    RECT {
                        bottom: 1320,
                        ..footer
                    }
                )
                .is_none());
            assert!(req.docked(nav, nav, footer).is_none());
        }

        #[test]
        fn viewport_on_secondary_monitor_is_translated_only_at_the_same_dpi() {
            let request = Request {
                handle: 1,
                pid: 9,
                x: -1700,
                y: 16,
                w: 1400,
                h: 950,
                dpi: 1.25,
                hint: Some(320.0),
                when: Instant::now(),
            };
            let area = RECT {
                left: -1700,
                top: 181,
                right: -1300,
                bottom: 900,
            };
            assert!(matches!(
                request.viewport(area, false),
                Some(Reading::Measured(0, 165, 400, 719))
            ));
            assert!(request.same_size(Request {
                x: 4,
                y: 2,
                ..request
            }));
            assert!(!request.same_size(Request {
                dpi: 1.5,
                ..request
            }));
            assert!(!request.same_size(Request { w: 1100, ..request }));
            assert!(!request.same_size(Request { pid: 10, ..request }));
            assert!(request
                .viewport(
                    RECT {
                        left: -1200,
                        right: -800,
                        ..area
                    },
                    true
                )
                .is_none());
            assert!(request
                .viewport(
                    RECT {
                        right: -780,
                        ..area
                    },
                    false
                )
                .is_none());
            assert!(request.viewport(RECT { top: 18, ..area }, true).is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_command_presses_and_releases_only_the_client_chord() {
        let keys = standalone_input();
        for (i, expected) in [VK_CONTROL, VK_MENU, VK_O, VK_O, VK_MENU, VK_CONTROL]
            .into_iter()
            .enumerate()
        {
            assert_eq!(keys[i].r#type, INPUT_KEYBOARD);
            let event = unsafe { keys[i].Anonymous.ki };
            assert_eq!(event.wVk, expected);
            assert_eq!(event.dwFlags, if i < 3 { 0 } else { KEYEVENTF_KEYUP });
        }
    }

    #[test]
    fn an_unrelated_pinned_predecessor_must_not_pin_a_normal_overlay() {
        let panel = 1usize as HWND;
        let other = 2usize as HWND;
        assert_eq!(order(panel, panel, false, false, false), Order::Keep);
        assert_eq!(order(panel, other, false, false, true), Order::AboveNormal);
        assert_eq!(
            order(panel, other, false, false, false),
            Order::After(other)
        );
        assert_eq!(
            order(panel, null_mut(), true, false, false),
            Order::AbovePinned
        );
        assert_eq!(order(panel, panel, false, true, true), Order::AboveNormal);
    }

    // Real z-order on invisible, non-activating, in-process test windows only.
    // No desktop client, UI Automation, foreground changes or input simulation.
    struct Fixture(HWND);
    impl Fixture {
        unsafe fn new() -> Self {
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                wide("STATIC").as_ptr(),
                null(),
                WS_POPUP,
                -24000,
                -24000,
                30,
                30,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!h.is_null());
            Self(h)
        }
        unsafe fn behind(&self, above: HWND) {
            assert_ne!(SetWindowPos(self.0, above, 0, 0, 0, 0, FLAGS), 0);
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }
    const FLAGS: u32 = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER;
    // All fixture HWNDs share the desktop's z-order, including hidden ones.
    static FIXTURE_STACK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn desktop_mode_changes_without_a_config_write() {
        use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
        let _stack = FIXTURE_STACK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let host = Fixture::new();
            for dark in [1i32, 0, 1] {
                let hr = DwmSetWindowAttribute(
                    host.0,
                    DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                    (&dark as *const i32).cast(),
                    size_of::<i32>() as u32,
                );
                if hr < 0 {
                    // Older Windows versions may not support the attribute.
                    assert_eq!(Native::read_dark_mode(host.0), None);
                    return;
                }
                assert_eq!(Native::read_dark_mode(host.0), Some(dark != 0));
            }
        }
    }

    #[test]
    fn guarded_pane_stays_above_repeated_client_raises_then_returns_to_normal() {
        let _stack = FIXTURE_STACK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let host = Fixture::new();
            let pane = Fixture::new();
            pane.behind(HWND_TOP);
            for _ in 0..2 {
                assert!(activation::take_owner(pane.0, host.0));
                assert!(!activation::take_owner(pane.0, host.0));
                assert!(is_pinned(pane.0));
                // The client promotes itself with SWP_NOMOVE | SWP_NOSIZE |
                // SWP_NOACTIVATE. Our own placements use NOOWNERZORDER too.
                for rank in [HWND_TOPMOST, HWND_TOP, HWND_NOTOPMOST] {
                    assert_ne!(
                        SetWindowPos(
                            host.0,
                            rank,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE
                        ),
                        0
                    );
                    let mut above = GetWindow(host.0, GW_HWNDPREV);
                    while !above.is_null() && above != pane.0 {
                        above = GetWindow(above, GW_HWNDPREV);
                    }
                    assert_eq!(above, pane.0);
                    assert_eq!(GetWindow(pane.0, GW_OWNER), host.0);
                }
                activation::release_owner(pane.0, host.0);
                assert!(GetWindow(pane.0, GW_OWNER).is_null());
                assert!(!is_pinned(pane.0));
            }
            assert!(arrange(
                pane.0,
                host.0,
                stack(pane.0, host.0),
                zeroed(),
                FLAGS
            ));
            assert!(!is_pinned(pane.0));
            assert_eq!(IsWindowVisible(pane.0), 0);
        }
    }

    #[test]
    fn stale_predecessor_during_activation_is_retried_without_hiding() {
        let _stack = FIXTURE_STACK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let cover = Fixture::new();
            let host = Fixture::new();
            let pane = Fixture::new();
            cover.behind(HWND_TOP);
            host.behind(cover.0);
            pane.behind(host.0);
            let stale = Fixture::new();
            let order = Order::After(stale.0);
            drop(stale);
            assert!(arrange(pane.0, host.0, order, zeroed(), FLAGS));
            assert_eq!(GetWindow(host.0, GW_HWNDPREV), pane.0);
            assert_eq!(GetWindow(pane.0, GW_HWNDPREV), cover.0);
            assert!(!is_pinned(pane.0));
        }
    }

    #[test]
    fn synthetic_windows_restore_host_order_without_covering_a_third_window() {
        let _stack = FIXTURE_STACK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let cover = Fixture::new();
            let host = Fixture::new();
            let pane = Fixture::new();
            let restore = || {
                let placement = stack(pane.0, host.0);
                assert!(position(pane.0, host.0, placement, zeroed(), FLAGS));
                assert_eq!(GetWindow(host.0, GW_HWNDPREV), pane.0);
                assert_eq!(GetWindow(pane.0, GW_HWNDPREV), cover.0);
                assert_eq!(is_pinned(pane.0), is_pinned(host.0));
                assert_eq!(stack(pane.0, host.0), Order::Keep);
                assert_eq!(IsWindowVisible(pane.0), 0);
            };
            // Background launch, then the client is raised above the panel.
            cover.behind(HWND_TOP);
            host.behind(cover.0);
            pane.behind(host.0);
            restore();
            host.behind(cover.0);
            restore();
            // Pinning and unpinning must not leave the overlay in the wrong band.
            host.behind(HWND_TOPMOST);
            cover.behind(HWND_TOPMOST);
            assert!(is_pinned(host.0));
            restore();
            cover.behind(HWND_NOTOPMOST);
            host.behind(cover.0);
            assert!(!is_pinned(host.0));
            restore();
        }
    }
}
