#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]
#![allow(non_snake_case)]
slint::include_modules!();
mod appearance;
mod archive;
mod catalog;
mod check;
mod model;
mod platform;
mod preferences;
use appearance::Theme;
use chrono::Local;
use model::{Filter, State};
use platform::{columns, Host, Native};
use preferences::Preferences;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Model, Timer, TimerMode};
use std::{
    cell::RefCell,
    collections::HashSet,
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

enum Update {
    Preferences(Theme, Option<f64>),
    Activity(u64, Option<HashSet<String>>),
    Catalog(Result<catalog::Catalog, String>),
    Archived(String, Result<(), String>),
    ArchivePathChanged,
}

struct Controller {
    state: State,
    native: Option<Native>,
    theme: Theme,
    sidebar: Option<f64>,
    user_fold: bool,
    visible: bool,
    width: f64,
    dirty: Option<Instant>,
    events: mpsc::Sender<Update>,
    rx: mpsc::Receiver<Update>,
    next_settings: Instant,
    next_catalog: Instant,
    catalog_revision: u64,
    last_activity: Instant,
    pending_settings: bool,
    pending_catalog: bool,
    discard_catalog: bool,
    archive_click: Option<Instant>,
    archive_worker: Option<std::thread::JoinHandle<()>>,
    archive_checks: archive::ArchiveChecks,
    next_archive_check: Instant,
    next_host: Instant,
    next_login_check: Instant,
    error: bool,
}

impl Controller {
    fn demo(state: State) -> Self {
        let (events, rx) = mpsc::channel();
        Self {
            state,
            native: None,
            theme: Theme::default(),
            sidebar: None,
            user_fold: false,
            visible: false,
            width: 440.,
            events,
            rx,
            next_settings: Instant::now(),
            next_catalog: Instant::now(),
            catalog_revision: 0,
            last_activity: Instant::now(),
            pending_settings: false,
            pending_catalog: false,
            discard_catalog: false,
            archive_click: None,
            archive_worker: None,
            archive_checks: archive::ArchiveChecks::default(),
            next_archive_check: Instant::now(),
            next_host: Instant::now(),
            next_login_check: Instant::now(),
            dirty: None,
            error: false,
        }
    }
    fn modified(&mut self) {
        if self.native.is_some() {
            self.dirty = Some(Instant::now());
        }
    }
    fn flush(&mut self, ui: &Panel) {
        if self.dirty.take().is_some() && self.state.prefs.save().is_err() {
            ui.set_notice("界面偏好无法保存，本次仍然有效。".into());
        }
    }
    fn refresh(&mut self, ui: &Panel) {
        if self.pending_catalog || self.native.is_none() {
            return;
        }
        self.pending_catalog = true;
        let events = self.events.clone();
        ui.set_last_refresh("正在刷新…".into());
        std::thread::spawn(move || {
            let _ = events.send(Update::Catalog(catalog::read()));
        });
    }
    fn poll(&mut self, ui: &Panel) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Update::ArchivePathChanged => {
                    ui.set_notice("会话已归档，但原窗口又写入了旧路径，可能无法取消归档。".into());
                }
                Update::Archived(id, result) => {
                    if ui.get_archiving_id() != id.as_str() {
                        continue;
                    }
                    ui.set_archiving_id("".into());
                    match result {
                        Ok(()) => {
                            self.state.catalog.chats.retain(|chat| chat.id != id);
                            self.catalog_revision = self.catalog_revision.wrapping_add(1);
                            if ui.get_active_id() == id.as_str() {
                                ui.set_active_id("".into());
                            }
                            self.state.draw(ui);
                            ui.set_notice("".into());
                        }
                        Err(message) => {
                            self.archive_click = None;
                            ui.set_notice(message.into());
                        }
                    }
                    self.error = false;
                    // A catalog snapshot already in flight may predate the archive.
                    self.discard_catalog = self.pending_catalog;
                    self.refresh(ui);
                }
                Update::Activity(revision, running) => {
                    if revision != self.catalog_revision || self.state.catalog.waiting_for_workspace
                    {
                        continue;
                    }
                    if let Some(running) = running {
                        self.last_activity = Instant::now();
                        self.state.set_running(ui, running);
                    } else if self.last_activity.elapsed() >= Duration::from_secs(3) {
                        // A short database lock should not make a busy indicator blink.
                        self.state.set_running(ui, HashSet::new());
                    }
                }
                Update::Preferences(theme, width) => {
                    self.pending_settings = false;
                    self.sidebar = width;
                    let palette =
                        theme.palette(self.native.as_ref().is_some_and(Native::system_dark));
                    if palette != self.state.palette || self.state.scale != theme.scale() {
                        self.state.scale = theme.scale();
                        self.state.palette = palette;
                        self.state.draw(ui);
                    }
                    self.theme = theme;
                }
                Update::Catalog(result) => {
                    self.pending_catalog = false;
                    if std::mem::take(&mut self.discard_catalog) {
                        self.refresh(ui);
                        continue;
                    }
                    self.next_catalog = Instant::now() + Duration::from_secs(8);
                    match result {
                        Ok(data) => {
                            if data.waiting_for_workspace {
                                self.next_catalog = Instant::now() + Duration::from_secs(2);
                            }
                            if self.error {
                                ui.set_notice("".into());
                                self.error = false;
                            }
                            let now = Local::now();
                            self.state.refresh_time = format!("更新于 {}", now.format("%H:%M:%S"));
                            if self.state.catalog != data || self.state.today != now.date_naive() {
                                self.state.today = now.date_naive();
                                let old_auto = self.state.prefs.auto_colors.clone();
                                self.state.apply_catalog(data);
                                self.catalog_revision = self.catalog_revision.wrapping_add(1);
                                self.next_settings = Instant::now();
                                if old_auto != self.state.prefs.auto_colors {
                                    self.modified();
                                }
                                let active = ui.get_active_id();
                                if !active.is_empty()
                                    && !self
                                        .state
                                        .catalog
                                        .chats
                                        .iter()
                                        .any(|c| c.id == active.as_str())
                                {
                                    ui.set_active_id("".into());
                                }
                                self.state.draw(ui);
                            }
                            ui.set_last_refresh(
                                format!(
                                    "{} 条会话   {}",
                                    ui.get_sessions().row_count(),
                                    self.state.refresh_time
                                )
                                .into(),
                            );
                        }
                        Err(msg) => {
                            self.error = true;
                            ui.set_notice(msg.into());
                            ui.set_last_refresh("读取失败，请重试".into());
                        }
                    }
                }
            }
        }
    }
    fn size(&mut self, ui: &Panel, width: f64) {
        self.width = width;
        let (narrow, left) = columns(width, self.state.scale, self.state.prefs.split_ratio, 0.);
        if ui.get_narrow() != narrow {
            ui.set_showing_projects(false);
            ui.set_narrow(narrow);
        }
        if ui.get_left() != left as f32 {
            ui.set_left(left as f32);
        }
    }
    fn tick(&mut self, ui: &Panel) {
        self.poll(ui);
        let now = Instant::now();
        if now >= self.next_archive_check {
            self.next_archive_check = now + Duration::from_secs(2);
            if self.archive_checks.pending() {
                let checks = self.archive_checks.clone();
                let events = self.events.clone();
                std::thread::spawn(move || {
                    if checks.changed_path() {
                        let _ = events.send(Update::ArchivePathChanged);
                    }
                });
            }
        }
        if self
            .dirty
            .is_some_and(|time| time.elapsed() >= Duration::from_millis(400))
        {
            self.flush(ui);
        }
        let Some(native) = self.native.as_mut() else {
            return;
        };
        match native.action() {
            action @ (1 | 2) => {
                self.user_fold = action == 2 && !self.user_fold;
                self.next_host = now;
                #[cfg(windows)]
                if !self.user_fold {
                    native.reveal();
                }
            }
            3 => {
                self.flush(ui);
                let _ = slint::quit_event_loop();
                return;
            }
            4 => self.user_fold = true,
            _ => {}
        }
        if now < self.next_host {
            return;
        }
        if ui.get_settings() && now >= self.next_login_check {
            self.next_login_check = now + Duration::from_secs(2);
            ui.set_follow_enabled(native.autostart());
        }
        if self.visible && !self.pending_settings && now >= self.next_settings {
            self.next_settings = now + Duration::from_secs(1);
            self.pending_settings = true;
            let events = self.events.clone();
            let revision = self.catalog_revision;
            let keys = (!ui.get_compact() && !self.state.catalog.waiting_for_workspace)
                .then(|| catalog::activity::keys(&self.state.catalog));
            std::thread::spawn(move || {
                if let Some(keys) = keys {
                    let _ = events.send(Update::Activity(revision, catalog::activity::read(&keys)));
                }
                let _ = events.send(Update::Preferences(Theme::read(), catalog::sidebar_width()));
            });
        }
        let Some(host) = native.sample(self.sidebar, self.state.scale) else {
            if self.visible {
                native.hide();
                ui.set_pause_indicators(true);
                self.visible = false;
            }
            #[cfg(windows)]
            let delay = if native.dialog_visible() { 90 } else { 350 };
            #[cfg(not(windows))]
            let delay = 350;
            self.next_host = now + Duration::from_millis(delay);
            return;
        };
        let (target, compact) = host.layout(self.user_fold, self.sidebar, self.state.scale);
        if !self.visible || ui.get_compact() != compact {
            ui.set_pause_indicators(compact);
            self.next_settings = now;
        }
        if ui.get_compact() != compact {
            if compact {
                self.state.picker.clear();
                ui.set_picker_name("".into());
            }
            ui.set_compact(compact);
        }
        #[cfg(windows)]
        native.chat_area(ui.get_chat_left(), ui.get_chat_top(), host.dpi);
        native.place(target.x, target.y, target.width, target.height);
        #[cfg(target_os = "macos")]
        {
            let p = &self.state.palette;
            let ready = native.material(!compact && p.material_tint.is_some(), p.dark);
            if ready != ui.get_material_ready() {
                ui.set_material_ready(ready);
            }
        }
        self.visible = true;
        if compact {
            return;
        }
        self.size(ui, target.width as f64 / host.dpi);
        let status = layout_label(&host, self.sidebar.is_some());
        if ui.get_layout_status() != status {
            ui.set_layout_status(status.into());
        }
        if now >= self.next_catalog {
            self.refresh(ui);
        }
    }
    fn activate(&mut self, ui: &Panel, kind: &str, id: &str) {
        if kind == "chat" && ui.get_archiving_id() == id {
            return;
        }
        match self.state.link(kind, id) {
            Err(msg) => ui.set_notice(msg.into()),
            Ok(url) => {
                if self.native.as_ref().is_some_and(|n| !n.open(&url)) {
                    ui.set_notice("无法唤起 Codex，请检查桌面应用和链接关联。".into());
                    return;
                }
                if kind == "chat" {
                    ui.set_active_id(id.into());
                } else {
                    ui.set_active_id("".into());
                }
                self.next_catalog = Instant::now() + Duration::from_secs(1);
            }
        }
    }

    fn archive(&mut self, ui: &Panel, id: &str) {
        // On fast completion the next row can slide under a double-click.
        if !ui.get_archiving_id().is_empty()
            || self
                .archive_click
                .is_some_and(|t| t.elapsed() < Duration::from_millis(400))
        {
            return;
        }
        let Some(target) = self.state.archive_target(id).cloned() else {
            return;
        };
        ui.set_notice("".into());
        self.archive_click = Some(Instant::now());
        ui.set_archiving_id(id.into());
        // The offscreen checks deliver synthetic completion events. They
        // never start a service or touch the user's conversations.
        let Some(native) = &self.native else { return };
        let Some(cli) = native.archive_cli() else {
            self.archive_click = None;
            ui.set_archiving_id("".into());
            ui.set_notice(archive::UNAVAILABLE.into());
            return;
        };
        let id = target.id.clone();
        let events = self.events.clone();
        let checks = self.archive_checks.clone();
        self.archive_worker = Some(std::thread::spawn(move || {
            let result = archive::run(&cli, target, &checks);
            let _ = events.send(Update::Archived(id, result));
        }));
    }

    fn action(&mut self, ui: &Panel, kind: &str, id: &str) {
        match kind {
            "archive" => self.archive(ui, id),
            "palette" => {
                self.state.picker = id.into();
                self.state.show_picker(ui);
            }
            "cancel" => {
                self.state.picker.clear();
                ui.set_picker_name("".into());
            }
            "color" => {
                self.state.choose_color(id);
                self.state.draw(ui);
                self.modified();
            }
            "fold" => {
                self.state.toggle_group(id);
                self.state.projects(ui);
                self.modified();
            }
            "project" | "group" | "all" => {
                self.state.filter = match kind {
                    "project" => Filter::Project(id.into()),
                    "group" => Filter::Section(id.into()),
                    _ => Filter::All,
                };
                ui.set_showing_projects(false);
                ui.set_query("".into());
                ui.set_searching(false);
                self.state.conversations(ui);
                ui.invoke_reset_scroll();
            }
            "search" => {
                self.state.conversations(ui);
                ui.invoke_reset_scroll();
            }
            "first" => {
                if let Some(item) = ui.get_sessions().row_data(0) {
                    self.activate(ui, "chat", &item.key);
                }
            }
            "chat" | "new" => self.activate(ui, kind, id),
            "collapse" => self.user_fold = true,
            "expand" => {
                self.user_fold = false;
                #[cfg(windows)]
                if let Some(n) = self.native.as_mut() {
                    n.reveal();
                }
            }
            "dismiss" => ui.set_notice("".into()),
            "quit" => {
                self.flush(ui);
                if self.native.is_some() {
                    let _ = slint::quit_event_loop();
                }
            }
            "refresh" => self.refresh(ui),
            "follow" => {
                let requested = !ui.get_follow_enabled();
                if let Some(native) = self.native.as_mut() {
                    match native.set_autostart(requested) {
                        Ok(()) => ui.set_notice("".into()),
                        Err(message) => ui.set_notice(message.into()),
                    }
                    ui.set_follow_enabled(native.autostart());
                    self.next_login_check = Instant::now() + Duration::from_secs(2);
                } else {
                    // The synthetic test surface never changes system login settings.
                    ui.set_follow_enabled(requested);
                }
            }
            "sort" => {
                self.state.prefs.old_first = !self.state.prefs.old_first;
                self.state.conversations(ui);
                ui.invoke_reset_scroll();
                self.modified();
            }
            _ => {}
        }
    }
}

fn layout_label(host: &Host, has_width: bool) -> &'static str {
    if host.viewport.is_some() {
        "已同步 ChatGPT 侧栏滚动区"
    } else if has_width {
        "已按 ChatGPT 保存的侧栏宽度自动调整"
    } else {
        "已按窗口大小和字号自动调整"
    }
}

fn bind(ui: &Panel, controller: Rc<RefCell<Controller>>) {
    let weak = ui.as_weak();
    let state = controller.clone();
    ui.on_action(move |kind, id| {
        if let Some(ui) = weak.upgrade() {
            state.borrow_mut().action(&ui, &kind, &id);
        }
    });
    let weak = ui.as_weak();
    let state = controller.clone();
    ui.on_resize_pane(move |pos| {
        if let Some(ui) = weak.upgrade() {
            let mut c = state.borrow_mut();
            let width = c.width;
            if width <= 0. || ui.get_narrow() {
                return;
            }
            c.state.prefs.split_ratio = if pos > 0. {
                (f64::from(pos) / width).clamp(0.01, 0.99)
            } else {
                0.
            };
            c.size(&ui, width);
            c.modified();
        }
    });
    let weak = ui.as_weak();
    ui.on_hotkey(move |command| {
        let Some(ui) = weak.upgrade() else { return };
        if !ui.get_picker_name().is_empty() || ui.get_showing_projects() {
            return;
        }
        let rows = ui.get_sessions();
        let len = rows.row_count();
        if len == 0 {
            return;
        }
        let i = rows.iter().position(|c| c.key == ui.get_active_id());
        let next = match command.as_str() {
            "next" => i.map(|i| (i + 1).min(len - 1)).unwrap_or(0),
            "prev" => i.unwrap_or(1).saturating_sub(1),
            _ => i.unwrap_or(0),
        };
        if let Some(row) = rows.row_data(next) {
            ui.set_active_id(row.key.clone());
            ui.invoke_reveal_row(next as i32);
            if command == "open" {
                controller.borrow_mut().activate(&ui, "chat", &row.key);
            }
        }
    });
}

fn raw_handle(ui: &Panel) -> Option<usize> {
    let handle = ui.window().window_handle();
    let raw = match handle.window_handle().ok()?.as_raw() {
        #[cfg(windows)]
        RawWindowHandle::Win32(w) => w.hwnd.get() as usize,
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(w) => w.ns_view.as_ptr() as usize,
        _ => return None,
    };
    (raw != 0).then_some(raw)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().collect();
    #[cfg(windows)]
    if let [_, option] = args.as_slice() {
        if option == "--enable-follow" || option == "--disable-follow" {
            let on = option == "--enable-follow";
            platform::startup::set_enabled(on)?;
            if platform::startup::enabled() != on {
                return Err("无法确认分栏登录项的状态。".into());
            }
            return Ok(());
        }
    }
    if let [_, flag, output] = args.as_slice() {
        if flag == "--check" {
            return check::run(std::path::Path::new(output));
        }
    }
    // Apply these attributes before the first show, including when the user
    // logs in before starting ChatGPT. Normal clicks can still focus the pane.
    let backend = slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|attributes| {
            #[cfg(windows)]
            let attributes = {
                use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
                attributes.with_skip_taskbar(true)
            };
            attributes.with_active(false)
        });
    backend.select()?;
    let ui = Panel::new()?;
    let probe = args.get(1).is_some_and(|arg| arg == "--startup-check");
    let theme = if probe {
        Theme::default()
    } else {
        Theme::read()
    };
    let prefs = if probe {
        Preferences::default()
    } else {
        Preferences::load()
    };
    let mut state = State::new(prefs, theme.palette(true));
    state.scale = theme.scale();
    state.draw(&ui);
    let mut app = Controller::demo(state);
    if !probe {
        app.sidebar = catalog::sidebar_width();
    }
    app.theme = theme;
    let app = Rc::new(RefCell::new(app));
    bind(&ui, app.clone());
    // winit creates the actual native surface when its event loop resumes,
    // after show() has returned. Keep the initial surface out of the way.
    ui.window()
        .set_position(slint::PhysicalPosition::new(-30000, -30000));
    ui.show()?;
    let timer = Timer::default();
    let weak = ui.as_weak();
    let ctrl = app.clone();
    let started = Instant::now();
    let ready = Rc::new(std::cell::Cell::new(false));
    let signal = ready.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(45), move || {
        if let Some(u) = weak.upgrade() {
            if !signal.get() {
                let Some(raw) = raw_handle(&u) else {
                    if started.elapsed() > Duration::from_secs(6) {
                        let _ = slint::quit_event_loop();
                    }
                    return;
                };
                signal.set(true);
                if probe {
                    let _ = slint::quit_event_loop();
                    return;
                }
                let mut native = Native::new(raw);
                native.hide();
                u.set_follow_enabled(native.autostart());
                let mut app = ctrl.borrow_mut();
                app.state.palette = app.theme.palette(native.system_dark());
                app.state.palette_to_ui(&u);
                app.native = Some(native);
            }
            ctrl.borrow_mut().tick(&u);
        }
    });
    let loop_result = slint::run_event_loop();
    // A normal exit must not abandon a pending archive's rollback.
    if let Some(worker) = app.borrow_mut().archive_worker.take() {
        let _ = worker.join();
    }
    app.borrow().archive_checks.changed_path();
    loop_result?;
    if !ready.get() {
        return Err("No native window handle after winit initialization".into());
    }
    app.borrow_mut().flush(&ui);
    Ok(())
}
