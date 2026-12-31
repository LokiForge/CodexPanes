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
    handoff: Option<Instant>,
}

thread_local! {
    static LINK: Cell<Option<Link>> = const { Cell::new(None) };
}

fn link() -> Option<Link> {
    LINK.try_with(Cell::get).ok().flatten()
}

impl Link {
    fn attached(self) -> bool {
        unsafe {
            let mut process = 0;
            GetWindowThreadProcessId(self.host, &mut process) == self.thread
                && process == self.pid
                && pid(self.panel) == GetCurrentProcessId()
                && IsWindowVisible(self.panel) != 0
                && IsIconic(self.panel) == 0
                && main_surface(self.host)
        }
    }

    fn host_is_front(self) -> bool {
        unsafe { GetForegroundWindow() == self.host && self.attached() }
    }

    fn holds(self, now: Instant, front: HWND) -> bool {
        self.handoff.is_some_and(|until| now < until)
            && (front.is_null() || front == self.host || front == self.panel)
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
            // Also expire on the normal positioning tick if a busy UI loop
            // deferred delivery of WM_TIMER.
            if old.handoff.is_some() && !old.holds(Instant::now(), unsafe { GetForegroundWindow() })
            {
                end_open(panel);
            }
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
            handoff: None,
        }));
    }
}

pub(super) fn detach(panel: HWND) {
    if let Some(old) = link().filter(|l| l.panel == panel) {
        LINK.set(None);
        unsafe {
            if old.handoff.is_some() {
                KillTimer(panel, HANDOFF_TIMER);
                release_owner(panel, old.host);
            }
            if !old.listener.is_null() {
                UnhookWinEvent(old.listener);
            }
            RemoveWindowSubclass(panel, Some(pane_message), SUBCLASS);
        }
    }
}

const ORDER_ONLY: u32 = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOMOVE | SWP_NOSIZE;
const HANDOFF_TIMER: usize = 0x4350_484f;
const HANDOFF: Duration = Duration::from_millis(800);

// A top-level tool window can belong to another top-level window. Only set
// GWLP_HWNDPARENT on our own unowned window. Never reparent a child, change
// styles on the client, or displace an owner installed by the window backend.
pub(super) unsafe fn take_owner(panel: HWND, host: HWND) -> bool {
    if panel.is_null()
        || host.is_null()
        || host == panel
        || pid(panel) != GetCurrentProcessId()
        || GetWindowLongW(panel, GWL_STYLE) as u32 & WS_CHILD != 0
        || !GetWindow(panel, GW_OWNER).is_null()
        || IsWindow(host) == 0
        || !GetWindow(host, GW_OWNER).is_null()
        || IsHungAppWindow(host) != 0
    {
        return false;
    }
    SetWindowLongPtrW(panel, GWLP_HWNDPARENT, host as isize);
    if GetWindow(panel, GW_OWNER) != host {
        return false;
    }
    // Enter the band before the owner does. Without this step the owner's
    // promotion can briefly move it in front of an unpinned owned window.
    if SetWindowPos(panel, HWND_TOPMOST, 0, 0, 0, 0, ORDER_ONLY) == 0 {
        release_owner(panel, host);
        return false;
    }
    true
}

pub(super) unsafe fn release_owner(panel: HWND, host: HWND) {
    if pid(panel) == GetCurrentProcessId() && GetWindow(panel, GW_OWNER) == host {
        SetWindowLongPtrW(panel, GWLP_HWNDPARENT, 0);
        if is_pinned(panel) && GetWindow(panel, GW_OWNER).is_null() {
            SetWindowPos(panel, HWND_NOTOPMOST, 0, 0, 0, 0, ORDER_ONLY);
        }
    }
}

// The desktop client briefly promotes itself into the topmost band. A normal
// "always on top" pane can still lose that race. Let the window manager keep
// the pane above its owner during activation, then detach the two queues.
pub(super) fn begin_open(panel: HWND) {
    let Some(mut active) = link().filter(|s| s.panel == panel && s.attached()) else {
        return;
    };
    unsafe {
        let front = GetForegroundWindow();
        if (front != active.host && front != panel) || is_pinned(active.host) {
            return;
        }
        if active.handoff.is_none() {
            if SetTimer(panel, HANDOFF_TIMER, 20, Some(check_handoff)) == 0 {
                return;
            }
            if !take_owner(panel, active.host) {
                KillTimer(panel, HANDOFF_TIMER);
                return;
            }
        }
        active.handoff = Some(Instant::now() + HANDOFF);
        LINK.set(Some(active));
        if !is_pinned(panel) {
            SetWindowPos(panel, HWND_TOPMOST, 0, 0, 0, 0, ORDER_ONLY);
        }
    }
}

// Both the placement timer and the foreground-event callback use this gate.
pub(super) fn protected(panel: HWND, host: HWND) -> bool {
    link().is_some_and(|s| {
        s.panel == panel
            && s.host == host
            && s.handoff.is_some()
            && unsafe { GetWindow(panel, GW_OWNER) == host }
    })
}

unsafe extern "system" fn check_handoff(panel: HWND, _: u32, _: usize, _: u32) {
    if let Some(active) = link().filter(|s| s.panel == panel && s.handoff.is_some()) {
        if !active.holds(Instant::now(), GetForegroundWindow()) || !active.attached() {
            end_open(panel);
        }
    }
}

pub(super) fn end_open(panel: HWND) {
    let Some(mut active) = link().filter(|s| s.panel == panel && s.handoff.is_some()) else {
        return;
    };
    active.handoff = None;
    LINK.set(Some(active));
    unsafe {
        KillTimer(panel, HANDOFF_TIMER);
        release_owner(panel, active.host);
        // Recalculate adjacency even when the user has switched applications.
        // Do not demote the companion of a genuinely topmost client.
        if active.attached() {
            let placement = stack(panel, active.host);
            if placement != Order::Keep {
                arrange(panel, active.host, placement, zeroed(), ORDER_ONLY);
            }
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
            arrange(panel, active.host, placement, zeroed(), ORDER_ONLY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protection_survives_both_client_raises_and_expires_on_switch_or_timeout() {
        let start = Instant::now();
        let active = Link {
            panel: 1usize as HWND,
            host: 2usize as HWND,
            pid: 12,
            thread: 13,
            listener: null_mut(),
            list: None,
            handoff: Some(start + HANDOFF),
        };
        assert!(active.holds(start, active.panel));
        assert!(active.holds(start + Duration::from_millis(209), null_mut()));
        assert!(active.holds(start + Duration::from_millis(300), active.host));
        assert!(active.holds(start + Duration::from_millis(338), active.host));
        assert!(!active.holds(start + Duration::from_millis(350), 3usize as HWND));
        assert!(!active.holds(start + HANDOFF, active.host));
        assert!(!Link {
            handoff: None,
            ..active
        }
        .holds(start, active.panel));
    }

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
            handoff: None,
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
