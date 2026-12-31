//! Keep the client in front of the desktop and the pane just above the client.
//! Only listen to foreground notifications from the verified client thread.
//! All callbacks run on our UI thread and never borrow the Slint controller.
use super::*;
use std::cell::Cell;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};

#[derive(Clone, Copy)]
struct Link {
    panel: HWND,
    host: HWND,
    pid: u32,
    thread: u32,
    listener: HWINEVENTHOOK,
    list: Option<(i32, i32, i32)>,
}

thread_local! {
    static LINK: Cell<Option<Link>> = const { Cell::new(None) };
}

fn link() -> Option<Link> {
    LINK.try_with(Cell::get).ok().flatten()
}

impl Link {
    fn host_is_front(self) -> bool {
        unsafe {
            let mut process = 0;
            GetForegroundWindow() == self.host
                && GetWindowThreadProcessId(self.host, &mut process) == self.thread
                && process == self.pid
                && pid(self.panel) == GetCurrentProcessId()
                && IsWindowVisible(self.panel) != 0
                && IsIconic(self.panel) == 0
                && main_surface(self.host)
        }
    }

    fn list_click(self, message: u32, bounds: RECT, x: i32, y: i32) -> bool {
        let Some((left, top, inset)) = self.list else {
            return false;
        };
        message == WM_LBUTTONDOWN
            && x >= bounds.left + left + inset
            && x < bounds.right - inset
            && y >= bounds.top + top
            && y < bounds.bottom
    }
}

const SUBCLASS: usize = 0x4350;

pub(super) fn follow(panel: HWND, client: &Client, left: f32, top: f32, dpi: f64) {
    let list = (left >= 0.).then(|| {
        let pixels = |n: f32| (n as f64 * dpi).round() as i32;
        (pixels(left), pixels(top), pixels(8.))
    });
    if let Some(old) = link() {
        if (old.panel, old.host, old.pid, old.thread)
            == (panel, client.hwnd, client.pid, client.thread)
        {
            LINK.set(Some(Link { list, ..old }));
            return;
        }
        detach(old.panel);
    }
    unsafe {
        if pid(panel) != GetCurrentProcessId() || client.pid == 0 || client.thread == 0 {
            return;
        }
        // Subclass our own tool window only. If either API is unavailable,
        // normal input delivery and the regular positioning timer still work.
        SetWindowSubclass(panel, Some(pane_message), SUBCLASS, 0);
        let listener = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            null_mut(),
            Some(foreground),
            client.pid,
            client.thread,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        LINK.set(Some(Link {
            panel,
            host: client.hwnd,
            pid: client.pid,
            thread: client.thread,
            listener,
            list,
        }));
    }
}

pub(super) fn detach(panel: HWND) {
    if let Some(old) = link().filter(|l| l.panel == panel) {
        LINK.set(None);
        unsafe {
            if !old.listener.is_null() {
                UnhookWinEvent(old.listener);
            }
            RemoveWindowSubclass(panel, Some(pane_message), SUBCLASS);
        }
    }
}

unsafe extern "system" fn pane_message(
    panel: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        detach(panel);
    } else if msg == WM_MOUSEACTIVATE && l as u16 == HTCLIENT as u16 {
        if let Some(active) = link().filter(|s| s.panel == panel && s.host_is_front()) {
            let mut bounds: RECT = zeroed();
            let mut point: POINT = zeroed();
            if GetCursorPos(&mut point) != 0
                && GetWindowRect(panel, &mut bounds) != 0
                && active.list_click((l as u32) >> 16, bounds, point.x, point.y)
            {
                // Preserve the mouse message (MA_NOACTIVATEANDEAT would lose it).
                return MA_NOACTIVATE as LRESULT;
            }
        }
    }
    DefSubclassProc(panel, msg, w, l)
}

unsafe extern "system" fn foreground(
    listener: HWINEVENTHOOK,
    event: u32,
    host: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        if let Some(active) = link().filter(|s| s.listener == listener && s.host == host) {
            restore_if_front(active.panel);
        }
    }
}

pub(super) fn restore_if_front(panel: HWND) {
    let Some(active) = link().filter(|s| s.panel == panel && s.host_is_front()) else {
        return;
    };
    let placement = stack(panel, active.host);
    if placement != Order::Keep {
        // Change only z-order. Never unhide a pane, activate it or change size.
        unsafe {
            arrange(
                panel,
                active.host,
                placement,
                zeroed(),
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_chat_list_left_clicks_keep_host_focus() {
        let area = RECT {
            left: -2560,
            top: 188,
            right: -2001,
            bottom: 1300,
        };
        let active = Link {
            panel: null_mut(),
            host: null_mut(),
            pid: 0,
            thread: 0,
            listener: null_mut(),
            list: Some((215, 65, 10)),
        };
        assert!(active.list_click(WM_LBUTTONDOWN, area, -2200, 308));
        assert!(!active.list_click(WM_LBUTTONDOWN, area, -2200, 228)); // search
        assert!(!active.list_click(WM_LBUTTONDOWN, area, -2490, 308)); // projects
        assert!(!active.list_click(WM_LBUTTONDOWN, area, -2004, 308)); // scrollbar
        assert!(!active.list_click(WM_RBUTTONDOWN, area, -2200, 308));
        assert!(!Link {
            list: None,
            ..active
        }
        .list_click(WM_LBUTTONDOWN, area, -2200, 308));
    }
}
