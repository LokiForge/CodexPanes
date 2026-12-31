//! Windows integration. The Slint window stays independent of the client: it is
//! never parented to another process and never promoted to global topmost.
use super::{Host, Viewport};
use std::{
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS},
    System::{LibraryLoader::GetModuleHandleW, Registry::*, Threading::*},
    UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{GetAsyncKeyState, IsWindowEnabled},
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

fn pid(hwnd: HWND) -> u32 {
    let mut id = 0;
    unsafe { GetWindowThreadProcessId(hwnd, &mut id) };
    id
}

// A Store package identity survives app version changes. The command-line
// executable and unrelated windows with a similar caption are not candidates.
fn is_desktop(id: u32) -> bool {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if process.is_null() {
            return false;
        }
        let mut family = [0u16; 256];
        let mut size = family.len() as u32;
        let mut image = [0u16; 1024];
        let mut len = image.len() as u32;
        let ok = GetPackageFamilyName(process, &mut size, family.as_mut_ptr()) == 0
            && String::from_utf16_lossy(&family).starts_with("OpenAI.Codex_")
            && QueryFullProcessImageNameW(process, 0, image.as_mut_ptr(), &mut len) != 0;
        CloseHandle(process);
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

fn avatar_down(host: HWND, r: RECT, dpi: f64) -> bool {
    // Only inspect the held primary button over the client's own account
    // corner. Never register a keyboard/mouse hook or retain cursor positions.
    unsafe {
        let mut p: POINT = zeroed();
        if GetForegroundWindow() != host
            || GetCursorPos(&mut p) == 0
            || p.x < r.left
            || p.x >= r.left + (300.0 * dpi) as i32
            || p.y < r.bottom - (70.0 * dpi) as i32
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

fn client_window(hwnd: HWND, process: u32) -> bool {
    unsafe {
        let required = WS_THICKFRAME | WS_MAXIMIZEBOX;
        IsWindowVisible(hwnd) != 0
            && IsIconic(hwnd) == 0
            && GetWindowLongW(hwnd, GWL_STYLE) as u32 & required == required
            && GetWindow(hwnd, GW_OWNER).is_null()
            && GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW == 0
            && process != GetCurrentProcessId()
            && is_desktop(process)
            && frame(hwnd).is_some()
    }
}

// On launch or when activated from the tray, our window can be foreground
// before we have seen the client. Find the first matching visible window in
// Z order. Never change any other process's activation or window state.
fn find_client() -> Option<(HWND, u32)> {
    unsafe {
        let mut current = GetTopWindow(null_mut());
        for _ in 0..1024 {
            if current.is_null() {
                break;
            }
            let process = pid(current);
            if client_window(current, process) {
                return Some((current, process));
            }
            current = GetWindow(current, GW_HWNDNEXT);
        }
        None
    }
}

pub struct Native {
    panel: HWND,
    host: HWND,
    host_pid: u32,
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
                host: null_mut(),
                host_pid: 0,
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

    pub fn sample(&mut self, saved_width: Option<f64>, _scale: f64) -> Option<Host> {
        if self.duplicate || self.panel.is_null() {
            return None;
        }
        unsafe {
            let front = GetForegroundWindow();
            if front.is_null() {
                return None;
            }
            let front_pid = pid(front);
            if front_pid == GetCurrentProcessId() {
                if self.host.is_null()
                    || pid(self.host) != self.host_pid
                    || frame(self.host).is_none()
                {
                    if self
                        .lookup
                        .is_some_and(|start| start.elapsed() < Duration::from_secs(1))
                    {
                        return None;
                    }
                    self.lookup = Some(Instant::now());
                    (self.host, self.host_pid) = find_client()?;
                }
            } else if front != self.host || front_pid != self.host_pid {
                if self.checked.is_some_and(|(w, p, time)| {
                    w == front as usize
                        && p == front_pid
                        && time.elapsed() < Duration::from_millis(750)
                }) {
                    return None;
                }
                if !client_window(front, front_pid) {
                    self.checked = Some((front as usize, front_pid, Instant::now()));
                    return None;
                }
                self.checked = None;
                self.host = front;
                self.host_pid = front_pid;
            }
            if self.host.is_null() || pid(self.host) != self.host_pid {
                return None;
            }
            let r = frame(self.host)?;
            let dots = GetDpiForWindow(self.host);
            if dots == 0 {
                return None;
            }
            let dpi = dots as f64 / 96.0;
            let held = avatar_down(self.host, r, dpi);
            if held && !self.avatar_held {
                let _ = COMMAND.compare_exchange(0, 4, Ordering::Relaxed, Ordering::Relaxed);
            }
            self.avatar_held = held;
            let request = geometry::Request::new(self.host, self.host_pid, r, dots, saved_width);
            let viewport = self.reader.sample(request)?;
            Some(Host {
                x: r.left,
                y: r.top,
                width: (r.right - r.left) as u32,
                height: (r.bottom - r.top) as u32,
                dpi,
                titlebar: 32.0,
                access: true,
                viewport,
            })
        }
    }

    pub fn place(&mut self, x: i32, y: i32, w: u32, h: u32) {
        unsafe {
            if self.panel.is_null() || pid(self.panel) != GetCurrentProcessId() {
                return;
            }
            let front = GetForegroundWindow();
            if self.host.is_null()
                || pid(self.host) != self.host_pid
                || (front != self.host && pid(front) != GetCurrentProcessId())
                || w == 0
                || h == 0
                || w > i32::MAX as u32
                || h > i32::MAX as u32
            {
                self.hide();
                return;
            }
            let mut rect: RECT = zeroed();
            let visible = IsWindowVisible(self.panel) != 0;
            let fits = visible
                && GetWindowRect(self.panel, &mut rect) != 0
                && rect.left == x
                && rect.top == y
                && rect.right - x == w as i32
                && rect.bottom - y == h as i32;
            // Clicking the client may have raised it over us. Restore just that
            // z-order relationship, without stealing activation or raising on every tick.
            let mut above = GetWindow(self.host, GW_HWNDPREV);
            for _ in 0..128 {
                if above.is_null() || above == self.panel {
                    break;
                }
                above = GetWindow(above, GW_HWNDPREV);
            }
            let raise = !visible || (front == self.host && above != self.panel);
            if fits && !raise {
                return;
            }
            let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
            if !raise {
                flags |= SWP_NOZORDER;
            }
            if fits {
                flags |= SWP_NOMOVE | SWP_NOSIZE;
            }
            SetWindowPos(self.panel, HWND_TOP, x, y, w as i32, h as i32, flags);
        }
    }

    pub fn hide(&mut self) {
        unsafe {
            if !self.panel.is_null()
                && pid(self.panel) == GetCurrentProcessId()
                && IsWindowVisible(self.panel) != 0
            {
                SetWindowPos(
                    self.panel,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_HIDEWINDOW | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
        }
    }

    pub fn open(&self, url: &str) -> bool {
        if !url.starts_with("codex://threads/") || url.chars().any(char::is_control) {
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

    pub fn request_access(&self) {}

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
                && self.hint == other.hint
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

    struct Worker {
        send: SyncSender<Request>,
        receive: Receiver<(Request, Reading)>,
    }

    impl Worker {
        fn start() -> Option<Self> {
            let (send, requests) = mpsc::sync_channel::<Request>(1);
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
                        while let Ok(req) = requests.recv() {
                            let answer = inspect(&client, req).unwrap_or(Reading::Unavailable);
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
    }

    impl Reader {
        // None means the client positively reports the main area against
        // the left edge. Some(None) requests the common automatic fallback.
        pub(super) fn sample(&mut self, request: Request) -> Option<Option<Viewport>> {
            let now = request.when;
            if self.worker.is_none() && self.next.is_none_or(|t| now >= t) {
                self.worker = Worker::start();
                if self.worker.is_none() {
                    self.next = Some(now + Duration::from_secs(30));
                }
            }
            let Some(worker) = &self.worker else {
                return Some(None);
            };
            if let Ok((source, reading)) = worker.receive.try_recv() {
                self.outstanding = false;
                if request.same_size(source) && source.when.elapsed() < Duration::from_millis(650) {
                    self.last = Some((source, reading));
                    let delay = if matches!(reading, Reading::Unavailable) {
                        1250
                    } else {
                        320
                    };
                    self.next = Some(now + Duration::from_millis(delay));
                } else {
                    self.last = None;
                    self.next = Some(now + Duration::from_millis(100));
                }
            }
            if self.last.is_some_and(|(old, _)| !request.same_size(old)) {
                self.last = None;
                self.next = None;
            }
            if !self.outstanding && self.next.is_none_or(|t| now >= t) {
                self.outstanding = worker.send.try_send(request).is_ok();
                self.next = Some(now + Duration::from_secs(5));
            }
            if let Some((old, reading)) = self.last {
                if old.when.elapsed() < Duration::from_millis(1200) {
                    match reading {
                        Reading::Measured(dx, dy, width, height) => {
                            return Some(Some(Viewport {
                                x: request.x + dx,
                                y: request.y + dy,
                                width,
                                height,
                            }))
                        }
                        Reading::Hidden => return None,
                        Reading::Unavailable => {}
                    }
                }
            }
            Some(None)
        }
    }

    struct Scan {
        walker: IUIAutomationTreeWalker,
        cache: IUIAutomationCacheRequest,
        request: Request,
        remaining: u8,
        main_at_left: bool,
    }

    unsafe fn inspect(client: &IUIAutomation2, req: Request) -> Option<Reading> {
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
            UIA_LandmarkTypePropertyId,
        ] {
            cache.AddProperty(prop).ok()?;
        }
        cache.AddPattern(UIA_ScrollPatternId).ok()?;
        let mut scan = Scan {
            walker: client.RawViewWalker().ok()?,
            cache,
            request: req,
            remaining: 76,
            main_at_left: false,
        };
        scan.visit(&root, 0, false)
            .or_else(|| scan.main_at_left.then_some(Reading::Hidden))
    }

    impl Scan {
        fn expired(&self) -> bool {
            self.remaining == 0 || self.request.when.elapsed() > Duration::from_millis(260)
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
            if role == Some(UIA_MainLandmarkTypeId)
                && offset <= 4.0
                && w >= req.w * 4 / 5
                && h >= req.h / 2
            {
                self.main_at_left = true;
                return None;
            }
            let navigation = navigation || role == Some(UIA_NavigationLandmarkTypeId);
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
