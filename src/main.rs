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
mod updates;
use appearance::Theme;
use chrono::Local;
use model::{Destination, Filter, State};
use platform::{columns, Native};
use preferences::Preferences;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

enum Update {
    Preferences(Theme, Option<f64>),
    Activity(u64, Option<catalog::activity::Activity>),
    Catalog(Result<catalog::Catalog, String>),
    Archived(String, Result<(), String>),
    Renamed(String, Result<(), String>),
    ArchivePathChanged,
    ReleaseChecked(Result<updates::Check, ()>),
    ReleaseDownloaded(Result<updates::installer::Staged, &'static str>),
    Restarted(Result<(), &'static str>),
}

enum RenameTarget {
    Chat(catalog::Chat),
    Project { id: String, original: String },
}

impl RenameTarget {
    fn is_stale(&self, catalog: &catalog::Catalog) -> bool {
        match self {
            Self::Chat(chat) => catalog.owned_chat(&chat.id).is_none(),
            Self::Project { id, original } => {
                catalog.project(id).is_none_or(|p| p.name != *original)
            }
        }
    }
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
    rename_target: Option<RenameTarget>,
    chat_worker: Option<std::thread::JoinHandle<()>>,
    archive_checks: archive::ArchiveChecks,
    next_archive_check: Instant,
    next_host: Instant,
    next_login_check: Instant,
    next_release_check: Instant,
    release: Option<updates::Release>,
    installed_image: Option<updates::installer::ImageId>,
    ready_update: Option<updates::installer::Staged>,
    restarting: bool,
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
            rename_target: None,
            chat_worker: None,
            archive_checks: archive::ArchiveChecks::default(),
            next_archive_check: Instant::now(),
            next_host: Instant::now(),
            next_login_check: Instant::now(),
            next_release_check: Instant::now() + Duration::from_secs(5),
            release: None,
            installed_image: None,
            ready_update: None,
            restarting: false,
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
    fn refresh(&mut self) {
        if self.pending_catalog || self.native.is_none() {
            return;
        }
        self.pending_catalog = true;
        let events = self.events.clone();
        std::thread::spawn(move || {
            let _ = events.send(Update::Catalog(catalog::read()));
        });
    }
    fn check_release(&mut self, ui: &Panel) {
        if ui.get_update_busy() || self.native.is_none() {
            return;
        }
        self.ready_update = None;
        self.next_release_check = Instant::now() + Duration::from_secs(24 * 60 * 60);
        ui.set_update_busy(true);
        ui.set_update_status("正在检查更新…".into());
        let events = self.events.clone();
        std::thread::spawn(move || {
            let _ = events.send(Update::ReleaseChecked(updates::check()));
        });
    }
    fn release_checked(&mut self, ui: &Panel, result: Result<updates::Check, ()>) {
        ui.set_update_busy(false);
        self.release = match result {
            Ok(updates::Check::Available(mut release)) => {
                let suffix = if self.native.is_some() && self.installed_image.is_none() {
                    release.digest = None;
                    "，请在发布页下载后手动替换"
                } else {
                    ""
                };
                ui.set_update_status(format!("发现新版本 {}{suffix}", release.version).into());
                Some(release)
            }
            Ok(updates::Check::PendingAsset) => {
                self.next_release_check = Instant::now() + Duration::from_secs(5 * 60);
                ui.set_update_status("暂无可用更新".into());
                None
            }
            Ok(updates::Check::Current) => {
                ui.set_update_status("已是最新版本".into());
                None
            }
            Err(()) => {
                ui.set_update_status("检查失败，请检查网络后重试。".into());
                self.next_release_check = Instant::now() + Duration::from_secs(60 * 60);
                None
            }
        };
        ui.set_update_available(self.release.is_some());
        ui.set_update_label(
            self.release
                .as_ref()
                .map_or("", updates::Release::label)
                .into(),
        );
    }
    fn install_release(&mut self, ui: &Panel) {
        if ui.get_update_busy() {
            return;
        }
        if self.ready_update.is_some() {
            ui.set_update_busy(true);
            self.finish_update(ui, true);
            return;
        }
        let (Some(native), Some(release)) = (&self.native, &self.release) else {
            return;
        };
        if release.digest.is_some() {
            ui.set_update_busy(true);
            ui.set_update_status("正在下载并校验更新…".into());
            let events = self.events.clone();
            let release = release.clone();
            let original = self.installed_image;
            std::thread::spawn(move || {
                let _ = events.send(Update::ReleaseDownloaded(
                    updates::installer::Staged::download(&release, original),
                ));
            });
            return;
        }
        let url = release.page();
        if !native.open_update(&url) {
            ui.set_update_status("无法打开浏览器，请从 GitHub 发布页下载。".into());
        }
    }
    fn finish_update(&mut self, ui: &Panel, confirmed: bool) {
        if self.ready_update.is_none() || !ui.get_update_busy() {
            return;
        }
        if ui.get_renaming() {
            return;
        }
        if !ui.get_archiving_id().is_empty()
            || self.chat_worker.as_ref().is_some_and(|w| !w.is_finished())
        {
            ui.set_update_status("下载完成，归档结束后重启分栏。".into());
            return;
        }
        if !confirmed && !self.archive_checks.safe_to_restart() {
            ui.set_update_busy(false);
            ui.set_update_status("原窗口仍持有归档会话。重启会结束归档路径校正。".into());
            ui.set_update_label("仍要更新并重启".into());
            return;
        }
        let Some(package) = self.ready_update.take() else {
            return;
        };
        ui.set_update_label("更新并重启".into());
        if self.dirty.is_some() {
            if self.state.prefs.save().is_err() {
                ui.set_update_busy(false);
                ui.set_update_status("未能保存分栏设置，已取消更新。".into());
                return;
            }
            self.dirty = None;
        }
        self.restarting = true;
        ui.set_update_status("正在启动新版分栏…".into());
        let events = self.events.clone();
        package.restart(move |result| {
            let _ = events.send(Update::Restarted(result));
        });
    }
    fn update_failure(&mut self, ui: &Panel, message: &'static str) {
        self.restarting = false;
        ui.set_update_busy(false);
        ui.set_update_status(message.into());
        ui.set_notice(message.into());
        // Allow manual installation after a failed update. Checking again
        // refreshes the asset and its digest before offering another try.
        if let Some(release) = &mut self.release {
            release.digest = None;
            ui.set_update_label(release.label().into());
        }
    }
    fn poll(&mut self, ui: &Panel) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Update::ReleaseChecked(result) => self.release_checked(ui, result),
                Update::ReleaseDownloaded(result) => match result {
                    Ok(package) => self.ready_update = Some(package),
                    Err(message) => self.update_failure(ui, message),
                },
                Update::Restarted(result) => match result {
                    Ok(()) => {
                        let _ = slint::quit_event_loop();
                        return;
                    }
                    Err(message) => self.update_failure(ui, message),
                },
                Update::ArchivePathChanged => {
                    ui.set_notice("会话已归档，但原窗口又写入了旧路径，可能无法取消归档。".into());
                }
                Update::Renamed(name, result) => {
                    ui.set_rename_saving(false);
                    let Some(RenameTarget::Chat(target)) = &self.rename_target else {
                        continue;
                    };
                    match result {
                        Ok(()) => {
                            if let Some(chat) = self.state.catalog.chats.iter_mut().find(|chat| {
                                chat.id == target.id
                                    && !chat.project_only
                                    && chat.title == target.title
                            }) {
                                chat.title = name;
                                self.state.conversations(ui);
                            }
                            self.close_rename(ui);
                            self.discard_catalog = self.pending_catalog;
                        }
                        Err(message) => ui.set_rename_error(message.into()),
                    }
                    self.refresh();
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
                    self.refresh();
                }
                Update::Activity(revision, activity) => {
                    if revision != self.catalog_revision || self.state.catalog.waiting_for_workspace
                    {
                        continue;
                    }
                    if let Some(activity) = activity {
                        self.last_activity = Instant::now();
                        self.state.set_activity(ui, activity);
                    } else if self.last_activity.elapsed() >= Duration::from_secs(3) {
                        // A short database lock should not make a busy indicator blink.
                        self.state.set_activity(ui, Default::default());
                    }
                }
                Update::Preferences(theme, width) => {
                    self.pending_settings = false;
                    self.sidebar = width;
                    #[cfg(windows)]
                    let window_dark = self.native.as_ref().and_then(Native::window_dark);
                    #[cfg(not(windows))]
                    let window_dark = None;
                    let palette = theme.window_palette(
                        window_dark,
                        self.native.as_ref().is_some_and(Native::system_dark),
                    );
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
                        self.refresh();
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
                            let today = Local::now().date_naive();
                            if self.state.catalog != data || self.state.today != today {
                                self.state.today = today;
                                let old_auto = self.state.prefs.auto_colors.clone();
                                self.state.apply_catalog(data);
                                if self
                                    .rename_target
                                    .as_ref()
                                    .is_some_and(|target| target.is_stale(&self.state.catalog))
                                {
                                    self.close_rename(ui);
                                }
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
                        }
                        Err(msg) => {
                            self.error = true;
                            ui.set_notice(msg.into());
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
        self.finish_update(ui, false);
        if self.restarting {
            return;
        }
        let now = Instant::now();
        if self.visible && now >= self.next_release_check {
            self.check_release(ui);
        }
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
            #[cfg(target_os = "macos")]
            5 => ui.set_notice(Native::STANDALONE_HINT.into()),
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
        #[cfg(windows)]
        if !self.visible {
            // The host is first known after sample(). Paint it correctly before showing.
            let palette = self
                .theme
                .window_palette(native.window_dark(), native.system_dark());
            if self.state.palette != palette {
                self.state.palette = palette;
                self.state.draw(ui);
            }
        }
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
            if ui.get_renaming() {
                self.close_rename(ui);
            }
            return;
        }
        self.size(ui, target.width as f64 / host.dpi);
        if now >= self.next_catalog {
            self.refresh();
        }
    }
    fn activate(&mut self, ui: &Panel, kind: &str, id: &str) {
        if kind == "chat" && ui.get_archiving_id() == id {
            return;
        }
        match self.state.destination(kind, id) {
            Err(msg) => ui.set_notice(msg.into()),
            Ok(destination) => {
                if let Some(native) = &self.native {
                    let opened = match destination {
                        Destination::Standalone => platform::check_standalone_binding()
                            .and_then(|_| native.new_standalone()),
                        Destination::Link(url) => native
                            .open(&url)
                            .then_some(())
                            .ok_or("无法唤起 Codex，请检查桌面应用和链接关联。"),
                    };
                    if let Err(message) = opened {
                        ui.set_notice(message.into());
                        return;
                    }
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

    fn begin_rename(&mut self, ui: &Panel, id: &str, project: bool) {
        if !ui.get_archiving_id().is_empty() || self.rename_target.is_some() {
            return;
        }
        let (target, title, original) = if project {
            let Some(p) = self.state.catalog.project(id) else {
                return;
            };
            (
                RenameTarget::Project {
                    id: id.into(),
                    original: p.name.clone(),
                },
                p.display_name(&self.state.prefs),
                p.name.as_str(),
            )
        } else {
            let Some(chat) = self.state.catalog.owned_chat(id) else {
                return;
            };
            (RenameTarget::Chat(chat.clone()), chat.title.as_str(), "")
        };
        self.rename_target = Some(target);
        #[cfg(windows)]
        if let Some(native) = &self.native {
            native.focus_editor();
        }
        ui.invoke_begin_rename(
            title.replace(['\r', '\n'], " ").into(),
            project,
            original.into(),
        );
    }

    fn close_rename(&mut self, ui: &Panel) {
        if !ui.get_rename_saving() {
            self.rename_target = None;
            ui.set_rename_error("".into());
            ui.invoke_close_rename();
        }
    }

    fn save_rename(&mut self, ui: &Panel, input: &str) {
        let Some(target) = self.rename_target.as_ref() else {
            return;
        };
        if ui.get_rename_saving() {
            return;
        }
        let name = input.trim();
        if name.is_empty() || name.contains(char::is_control) {
            ui.set_rename_error("请输入有效的单行名称。".into());
            return;
        }
        let target = match target {
            RenameTarget::Project { id, original } => {
                let key = catalog::path_key(id);
                let names = &mut self.state.prefs.project_names;
                if name == original {
                    names.remove(&key);
                } else {
                    names.insert(key, name.into());
                }
                self.modified();
                self.flush(ui);
                self.close_rename(ui);
                self.state.projects(ui);
                self.state.conversations(ui);
                return;
            }
            RenameTarget::Chat(chat) => chat,
        };
        if name == target.title.replace(['\r', '\n'], " ") {
            self.close_rename(ui);
            return;
        }
        ui.set_rename_error("".into());
        ui.set_rename_saving(true);
        if self.native.is_none() {
            // Offscreen checks only rename their in-memory fixture.
            let _ = self.events.send(Update::Renamed(name.to_owned(), Ok(())));
            return;
        }
        let target = target.clone();
        let name = name.to_owned();
        let events = self.events.clone();
        self.chat_worker = Some(std::thread::spawn(move || {
            let result = catalog::rename(&target, &name);
            let _ = events.send(Update::Renamed(name, result));
        }));
    }

    fn archive(&mut self, ui: &Panel, id: &str) {
        // On fast completion the next row can slide under a double-click.
        if ui.get_renaming()
            || !ui.get_archiving_id().is_empty()
            || self
                .archive_click
                .is_some_and(|t| t.elapsed() < Duration::from_millis(400))
        {
            return;
        }
        let Some(target) = self.state.catalog.owned_chat(id).cloned() else {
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
        self.chat_worker = Some(std::thread::spawn(move || {
            let result = archive::run(&cli, target, &checks);
            let _ = events.send(Update::Archived(id, result));
        }));
    }

    fn action(&mut self, ui: &Panel, kind: &str, id: &str) {
        if self.restarting {
            return;
        }
        match kind {
            "check-update" => self.check_release(ui),
            "install-update" => self.install_release(ui),
            "archive" => self.archive(ui, id),
            "rename" | "rename-project" => self.begin_rename(ui, id, kind == "rename-project"),
            "save-rename" => self.save_rename(ui, id),
            "cancel-rename" => self.close_rename(ui),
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
            "chat" | "new" | "new-standalone" => self.activate(ui, kind, id),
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
            _ => {}
        }
    }
}

fn bind(ui: &Panel, controller: Rc<RefCell<Controller>>) {
    ui.set_app_version(updates::CURRENT.into());
    let weak = ui.as_weak();
    let state = controller.clone();
    ui.on_action(move |kind, id| {
        if let Some(ui) = weak.upgrade() {
            state.borrow_mut().action(&ui, &kind, &id);
        }
    });
    let weak = ui.as_weak();
    ui.on_resize_pane(move |pos| {
        if let Some(ui) = weak.upgrade() {
            let mut c = controller.borrow_mut();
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
    if args.get(1).is_some_and(|s| s == "--after-update") {
        if let Some(pid) = args
            .get(2)
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<u32>().ok())
        {
            updates::installer::wait_for_previous(pid);
        }
    }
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
        app.installed_image = updates::installer::ImageId::current();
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
    // Finish pending saves and archive rollbacks before exiting.
    if let Some(worker) = app.borrow_mut().chat_worker.take() {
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
