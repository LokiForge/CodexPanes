#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]
#![allow(non_snake_case)]
slint::include_modules!();
mod appearance;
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
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

enum Update {
    Preferences(Theme, Option<f64>),
    Catalog(Result<catalog::Catalog, String>, bool),
}

struct Controller {
    state: State,
    native: Option<Native>,
    theme: Theme,
    sidebar: Option<f64>,
    user_fold: bool,
    all_local: bool,
    visible: bool,
    width: f64,
    dirty: Option<Instant>,
    events: mpsc::Sender<Update>,
    rx: mpsc::Receiver<Update>,
    next_settings: Instant,
    next_catalog: Instant,
    pending_settings: bool,
    pending_catalog: bool,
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
            all_local: false,
            visible: false,
            width: 440.,
            events,
            rx,
            next_settings: Instant::now(),
            next_catalog: Instant::now(),
            pending_settings: false,
            pending_catalog: false,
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
        let scope = self.all_local;
        let events = self.events.clone();
        ui.set_last_refresh("正在刷新…".into());
        std::thread::spawn(move || {
            let _ = events.send(Update::Catalog(catalog::read(scope), scope));
        });
    }
    fn poll(&mut self, ui: &Panel) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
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
                Update::Catalog(result, scope) => {
                    self.pending_catalog = false;
                    if scope != self.all_local {
                        self.next_catalog = Instant::now();
                        continue;
                    }
                    self.next_catalog = Instant::now() + Duration::from_secs(8);
                    match result {
                        Ok(data) => {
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
                                if old_auto != self.state.prefs.auto_colors {
                                    self.modified();
                                }
                                if self.state.catalog.account_required {
                                    ui.set_settings(false);
                                    ui.invoke_close_search();
                                    ui.set_showing_projects(false);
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
            1 => self.user_fold = false,
            2 => self.user_fold = !self.user_fold,
            3 => {
                self.flush(ui);
                let _ = slint::quit_event_loop();
                return;
            }
            4 => self.user_fold = true,
            _ => {}
        }
        if !self.pending_settings && now >= self.next_settings {
            self.next_settings = now + Duration::from_secs(if self.visible { 1 } else { 3 });
            self.pending_settings = true;
            let events = self.events.clone();
            std::thread::spawn(move || {
                let _ = events.send(Update::Preferences(Theme::read(), catalog::sidebar_width()));
            });
        }
        let Some(host) = native.sample(self.sidebar, self.state.scale) else {
            if self.visible {
                native.hide();
                self.visible = false;
            }
            return;
        };
        let (target, compact) = host.layout(self.user_fold, self.sidebar, self.state.scale);
        if ui.get_compact() != compact {
            if compact {
                self.state.picker.clear();
                ui.set_picker_name("".into());
            }
            ui.set_compact(compact);
        }
        native.place(target.x, target.y, target.width, target.height);
        self.visible = true;
        if compact {
            return;
        }
        self.size(ui, target.width as f64 / host.dpi);
        let status = layout_label(&host, self.sidebar.is_some());
        if ui.get_layout_status() != status {
            ui.set_layout_status(status.into());
        }
        if ui.get_needs_access() == host.access {
            ui.set_needs_access(!host.access);
        }
        if !self.state.catalog.account_required && now >= self.next_catalog {
            self.refresh(ui);
        }
    }
    fn activate(&mut self, ui: &Panel, kind: &str, id: &str) {
        match self.state.link(kind, id) {
            Err(msg) => ui.set_notice(msg.into()),
            Ok(url) => {
                if self.native.as_ref().is_some_and(|n| !n.open(&url)) {
                    ui.set_notice("无法唤起 Codex，请检查桌面应用和链接关联。".into());
                    return;
                }
                if kind == "chat" {
                    ui.set_active_id(id.into());
                }
                if self.state.prefs.fold_on_chat {
                    self.user_fold = true;
                }
                self.next_catalog = Instant::now() + Duration::from_secs(1);
            }
        }
    }
    fn action(&mut self, ui: &Panel, kind: &str, id: &str) {
        match kind {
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
                self.state.projects(ui);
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
            "expand" => self.user_fold = false,
            "access" => {
                if let Some(n) = &self.native {
                    n.request_access();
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
            "consent" => {
                self.all_local = true;
                self.refresh(ui);
            }
            "auto-fold" => {
                self.state.prefs.fold_on_chat = !self.state.prefs.fold_on_chat;
                ui.set_auto_fold(self.state.prefs.fold_on_chat);
                self.modified();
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
    } else if !host.access {
        "当前按窗口尺寸估算。允许辅助功能访问后可自动识别侧栏。"
    } else if has_width {
        "使用 ChatGPT 保存的侧栏宽度，自动估算上下边界。"
    } else {
        "暂时无法识别侧栏，已按窗口和字号自动调整。"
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
    if let [_, flag, output] = args.as_slice() {
        if flag == "--check" {
            return check::run(std::path::Path::new(output));
        }
    }
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()?;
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
                let mut app = ctrl.borrow_mut();
                app.state.palette = app.theme.palette(native.system_dark());
                app.state.palette_to_ui(&u);
                app.native = Some(native);
            }
            ctrl.borrow_mut().tick(&u);
        }
    });
    slint::run_event_loop()?;
    if !ready.get() {
        return Err("No native window handle after winit initialization".into());
    }
    app.borrow_mut().flush(&ui);
    Ok(())
}
