//! Offline smoke check for the production Slint panel. All pixels go to memory.
use crate::{
    appearance::Theme,
    catalog::{activity::Status, Catalog, Chat, Project},
    model::State,
    preferences::Preferences,
    Controller, Panel,
};
use chrono::{Local, TimeZone};
use slint::platform::{
    self,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    Key, Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent,
};
use slint::{ComponentHandle, LogicalPosition, Model, PhysicalSize, Rgb8Pixel, SharedPixelBuffer};
use std::{cell::RefCell, error::Error, fs, io::BufWriter, path::Path, rc::Rc, time::Duration};

type Check = Result<(), Box<dyn Error>>;

struct Offscreen(Rc<MinimalSoftwareWindow>, Rc<std::cell::Cell<u64>>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }

    // Advance only for snapshots of animated controls.
    fn duration_since_start(&self) -> Duration {
        Duration::from_millis(self.1.get())
    }

    fn cursor_flash_cycle(&self) -> Duration {
        Duration::ZERO
    }
}

fn require(ok: bool, message: &'static str) -> Check {
    if !ok {
        return Err(message.into());
    }
    Ok(())
}

fn sample() -> Result<State, Box<dyn Error>> {
    let mut state = State::new(Preferences::default(), Theme::default().palette(true));
    // Use a local wall time so date groups and clock labels match in all time zones.
    let anchor = Local
        .with_ymd_and_hms(2026, 5, 20, 17, 42, 0)
        .earliest()
        .ok_or("unavailable fixture date")?;
    state.today = anchor.date_naive();
    let names = [
        "星图客户端",
        "设计系统",
        "活动页面",
        "工作台",
        "文档中心",
        "数据看板",
        "任务队列",
        "消息服务",
        "支付沙箱",
        "工具箱",
        "实验室",
    ];
    let projects: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, &name)| {
            let (section_id, section_name) = match i {
                0..=1 => ("pinned", "已置顶"),
                2..=5 => ("custom:studio", "产品研发"),
                _ => ("projects", "项目"),
            };
            Project {
                id: format!("/sample/project-{}", i + 1),
                name: name.into(),
                section_id: section_id.into(),
                section_name: section_name.into(),
                collapsed: false,
            }
        })
        .collect();
    let titles = [
        "补齐离线状态下的首页提示",
        "统一深色模式的按钮配色",
        "优化邀请页的移动端布局",
        "修复登录后出现的空白页",
        "整理快速上手示例",
        "补全图表的日期筛选",
        "检查重试间隔与超时策略",
        "调整邮件模板行距",
        "测试订单退款流程",
        "给打包脚本添加校验",
        "对比本地搜索性能",
        "验证登录页的键盘导航",
        "检查输入框尺寸和焦点样式",
        "配置海报图片的自动裁切",
        "保留任务列表滚动位置",
        "同步安装指南与版本号",
        "导出多选报表为 CSV",
        "缩短批处理日志保留时间",
        "合并重复的登录提醒",
        "核对跨时区结算日期",
        "生成统一测试目录",
        "测量长标题的渲染开销",
        "修复地图缩放手势冲突",
        "设计轻量图标集",
    ];
    let chats = titles
        .iter()
        .enumerate()
        .map(|(i, &title)| Chat {
            project_only: false,
            id: format!("00000000-0000-4000-8000-{:012}", i + 1),
            history_id: Some(format!("00000000-0000-4000-8000-{:012}", i + 1)),
            title: title.into(),
            project_id: projects[i % projects.len()].id.clone(),
            updated_at: anchor.timestamp() - ((i / 6) * 86400 + (i % 6) * 5100) as i64,
        })
        .collect();
    state.apply_catalog(Catalog {
        projects,
        chats,
        waiting_for_workspace: false,
    });
    Ok(state)
}

fn click(window: &MinimalSoftwareWindow, x: f32, y: f32) {
    pointer_click(window, x, y, PointerEventButton::Left);
}

fn pointer_click(window: &MinimalSoftwareWindow, x: f32, y: f32, button: PointerEventButton) {
    platform::update_timers_and_animations();
    let size = window.size();
    let mut frame = SharedPixelBuffer::<Rgb8Pixel>::new(size.width, size.height);
    for _ in 0..2 {
        window.request_redraw();
        window.draw_if_needed(|r| {
            r.render(frame.make_mut_slice(), size.width as usize);
        });
    }
    let position = LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    window.dispatch_event(WindowEvent::PointerExited);
    platform::update_timers_and_animations();
}

fn key(window: &MinimalSoftwareWindow, text: impl Into<slint::SharedString>) {
    let text = text.into();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
    platform::update_timers_and_animations();
}

fn frame(window: &MinimalSoftwareWindow) -> Result<SharedPixelBuffer<Rgb8Pixel>, Box<dyn Error>> {
    let size = window.size();
    let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(size.width, size.height);
    // Flush bindings after model changes and allow ListView to measure visible rows.
    for _ in 0..3 {
        platform::update_timers_and_animations();
        window.request_redraw();
        let drew = window.draw_if_needed(|renderer| {
            renderer.render(buffer.make_mut_slice(), size.width as usize);
        });
        require(drew, "Slint did not render the preview")?;
    }
    Ok(buffer)
}

// Compare rendered rows at rest, including the section bands, guide rails and
// glyph shapes. Exclude the fixed header, scrollbar and animated chat column.
fn project_pixels(window: &MinimalSoftwareWindow, ui: &Panel) -> Result<Vec<u8>, Box<dyn Error>> {
    let width = window.size().width as usize;
    let list_width = if ui.get_narrow() {
        width
    } else {
        ui.get_left() as usize
    };
    require(
        list_width > 10 && list_width <= width && (!ui.get_narrow() || ui.get_showing_projects()),
        "project list must be visible for pixel comparison",
    )?;
    let buffer = frame(window)?;
    let mut pixels = Vec::new();
    for row in buffer
        .as_bytes()
        .chunks_exact(width * 3)
        .skip(ui.get_chat_top() as usize)
    {
        pixels.extend_from_slice(&row[..(list_width - 10) * 3]);
    }
    require(!pixels.is_empty(), "empty project list snapshot")?;
    Ok(pixels)
}

fn preview(window: &MinimalSoftwareWindow, output: &Path, name: &str) -> Check {
    let size = window.size();
    let buffer = frame(window)?;
    let pixels = buffer.as_bytes();
    if matches!(name, "expanded.png" | "light.png" | "docked.png") {
        let (bg, ink, accent) = match name {
            "expanded.png" => ([17, 17, 17], [252, 252, 252], [1, 105, 204]),
            "docked.png" => ([28, 28, 28], [255, 255, 255], [51, 156, 255]),
            _ => ([244, 247, 251], [34, 38, 41], [155, 39, 116]),
        };
        let count = |rgb: [u8; 3]| pixels.chunks_exact(3).filter(|p| *p == rgb).count();
        require(count(bg) > 50_000, "configured background was altered")?;
        require(count(ink) > 20, "configured foreground was altered")?;
        require(count(accent) > 20, "missing selection accent")?;
    }
    let file = BufWriter::new(fs::File::create(output.join(name))?);
    let mut encoder = png::Encoder::new(file, size.width, size.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    let visible_ink = pixels
        .chunks_exact(3)
        .filter(|c| c[0] > 145 && c[1] > 145 && c[2] > 145)
        .count();
    require(visible_ink > 20, "empty preview or missing foreground")?;
    if name == "compact.png" {
        let blue = pixels
            .chunks_exact(3)
            .filter(|c| c[2] > 200 && c[0] < 100)
            .count();
        require(
            blue * 2 > (size.width * size.height) as usize,
            "collapsed tab background",
        )?;
    }
    Ok(())
}

fn exercise(output: &Path) -> Check {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(std::cell::Cell::new(100));
    platform::set_platform(Box::new(Offscreen(window.clone(), clock.clone())))?;
    let ui = Panel::new()?;
    let state = sample()?;
    state.draw(&ui);
    let app = Rc::new(RefCell::new(Controller::demo(state)));
    crate::bind(&ui, app.clone());
    let resize = |width: u32, height: u32| {
        app.borrow_mut().size(&ui, f64::from(width));
        window.set_size(PhysicalSize::new(width, height));
        platform::update_timers_and_animations();
    };
    let action = |kind: &str, id: &str| ui.invoke_action(kind.into(), id.into());
    resize(480, 716);
    ui.show()?;
    require(!ui.get_narrow() && ui.get_left() > 0.0, "expanded columns")?;
    require(
        ui.get_sessions().row_count() == 24
            && !ui.get_filtered()
            && ui.get_filter_title() == "全部",
        "initial chat title and list",
    )?;
    let folders = ui.get_folders();
    require(
        folders.row_count() == 14 && folders.iter().filter(|p| p.section).count() == 3,
        "11 projects and three sections",
    )?;
    let studio = folders.row_data(3).ok_or("missing section")?;
    let project = folders.row_data(4).ok_or("missing project")?;
    require(
        studio.section && !project.section && project.grouped,
        "section and project rows",
    )?;
    let first = ui.get_sessions().row_data(0).ok_or("missing chat")?;
    let third = ui.get_sessions().row_data(2).ok_or("missing marker")?;
    require(
        first.day == "今天" && first.clock == "17:42" && first.project == "星图客户端",
        "chat date, time or project",
    )?;
    require(
        ui.get_sessions()
            .row_data(6)
            .is_some_and(|row| row.day == "昨天"),
        "day grouping",
    )?;
    action("chat", &first.key);
    require(ui.get_active_id() == first.key, "chat selection")?;
    let colors = r##"
        [desktop]
        appearanceTheme = "system"
        [desktop.appearanceLightChromeTheme]
        opaqueWindows = true
        surface = "#f4f7fb"
        ink = "#222629"
        accent = "#9b2774"
        [desktop.appearanceDarkChromeTheme]
        opaqueWindows = true
        surface = "#111111"
        ink = "#fcfcfc"
        accent = "#0169cc"
    "##;
    let theme = Theme::parse(colors.as_bytes())?;
    #[cfg(target_os = "macos")]
    {
        use slint::platform::software_renderer::PremultipliedRgbaColor;
        let size = window.size();
        let mut pixels =
            vec![PremultipliedRgbaColor::default(); (size.width * size.height) as usize];
        let rows = ui.get_sessions();
        let alpha = ui.get_material_tint().alpha();
        require((1..255).contains(&alpha), "translucent material tint")?;
        for ready in [true, false, true, false] {
            ui.set_material_ready(ready);
            window.request_redraw();
            window.draw_if_needed(|r| {
                r.render(&mut pixels, size.width as usize);
            });
            let expected = if ready { alpha } else { 255 };
            require(
                pixels[0].alpha == expected && pixels[size.width as usize - 1].alpha == expected,
                "both columns must composite the background exactly once",
            )?;
            require(
                ui.get_sessions() == rows && ui.get_active_id() == first.key,
                "material change replaced the session list or selection",
            )?;
        }
    }
    for (palette, name) in [
        (Theme::default().palette(true), "docked.png"),
        (theme.palette(false), "light.png"),
        (theme.palette(true), "expanded.png"),
    ] {
        {
            let mut controller = app.borrow_mut();
            controller.state.palette = palette;
            controller.state.draw(&ui);
        }
        require(
            ui.get_active_id() == first.key,
            "selection lost on theme change",
        )?;
        preview(&window, output, name)?;
    }

    // Change activity without replacing the model or changing selection.
    let publish = |revision, keys: &[&str]| {
        let ids = keys
            .iter()
            .map(|s| (s.to_string(), Status::Running))
            .collect();
        let mut c = app.borrow_mut();
        c.events
            .send(crate::Update::Activity(revision, Some(ids)))
            .unwrap();
        c.poll(&ui);
    };
    let rows = ui.get_sessions();
    let notify = |items: &[(&str, Status)]| {
        let data = items
            .iter()
            .map(|(id, status)| (id.to_string(), *status))
            .collect();
        let mut c = app.borrow_mut();
        c.events
            .send(crate::Update::Activity(0, Some(data)))
            .unwrap();
        c.poll(&ui);
    };
    let sibling = rows.row_data(13).ok_or("same project")?;
    notify(&[
        (first.key.as_str(), Status::Running),
        (third.key.as_str(), Status::Waiting),
        (sibling.key.as_str(), Status::Waiting),
    ]);
    require(
        rows.iter().filter(|r| r.waiting && !r.running).count() == 2
            && ui.get_folders().iter().filter(|p| p.waiting).count() == 1
            && ui
                .get_folders()
                .iter()
                .any(|p| p.key == project.key && p.waiting)
            && ui.get_active_id() == first.key,
        "project waiting badge is shared across matching chats",
    )?;
    preview(&window, output, "waiting.png")?;
    action("fold", &studio.key);
    require(
        ui.get_folders()
            .iter()
            .any(|r| r.section && r.folded && r.waiting && r.key == studio.key),
        "folded section preserves the question indicator",
    )?;
    notify(&[
        (first.key.as_str(), Status::Waiting),
        (third.key.as_str(), Status::Waiting),
    ]);
    {
        let mut c = app.borrow_mut();
        c.state.palette = theme.palette(false);
        c.state.palette_to_ui(&ui);
        c.state.projects(&ui);
    }
    ui.invoke_resize_pane(148.0);
    preview(&window, output, "waiting-folded.png")?;
    ui.invoke_resize_pane(0.0);
    {
        let mut c = app.borrow_mut();
        c.state.palette = theme.palette(true);
        c.state.palette_to_ui(&ui);
    }
    action("fold", &studio.key);
    require(
        ui.get_folders()
            .iter()
            .any(|r| r.key == project.key && r.waiting)
            && !ui.get_folders().iter().any(|r| r.section && r.waiting)
            && ui.get_sessions() == rows,
        "unfolding restores the project badge without resetting conversations",
    )?;
    notify(&[
        (third.key.as_str(), Status::Running),
        (sibling.key.as_str(), Status::Waiting),
    ]);
    require(
        ui.get_folders()
            .iter()
            .any(|p| p.key == project.key && p.waiting)
            && rows.row_data(2).is_some_and(|r| r.running && !r.waiting),
        "other question keeps the project waiting",
    )?;
    publish(0, &[]);
    require(
        !ui.get_folders().iter().any(|p| p.waiting) && !rows.iter().any(|r| r.waiting),
        "last answer cleared both badges",
    )?;
    let busy = [first.key.as_str(), third.key.as_str()];
    publish(0, &busy);
    require(
        rows.iter().filter(|r| r.running).count() == 2,
        "update in place",
    )?;
    let before = frame(&window)?;
    preview(&window, output, "running.png")?;
    clock.set(340);
    let after = frame(&window)?;
    preview(&window, output, "running-next.png")?;
    let mut changed = 0;
    for (index, (a, b)) in before
        .as_bytes()
        .chunks_exact(3)
        .zip(after.as_bytes().chunks_exact(3))
        .enumerate()
    {
        if a != b {
            let (x, y) = (index % 480, index / 480);
            require(
                (441..464).contains(&x) && ((91..114).contains(&y) || (227..250).contains(&y)),
                "animation moved other row content",
            )?;
            changed += 1;
        }
    }
    require(changed > 32, "running arc did not rotate")?;
    publish(1, &[]);
    require(
        rows.row_data(0).is_some_and(|r| r.running),
        "stale activity result accepted",
    )?;
    publish(0, &[third.key.as_str()]);
    require(
        rows.row_data(0).is_some_and(|r| !r.running)
            && rows.row_data(2).is_some_and(|r| r.running)
            && ui.get_active_id() == first.key,
        "finish or selection changed wrong row",
    )?;
    publish(0, &[]);
    require(
        !rows.iter().any(|r| r.running),
        "completed turns still spinning",
    )?;
    publish(0, &busy);
    // Exercise real Slint hit targets, not only the model callbacks.
    let second = rows.row_data(1).ok_or("second conversation")?;
    click(&window, 424., 171.);
    require(
        ui.get_renaming()
            && ui.get_chat_left() < 0.
            && ui.get_archiving_id().is_empty()
            && ui.get_active_id() == first.key,
        "rename activated or archived a conversation",
    )?;
    preview(&window, output, "rename.png")?;
    key(&window, " ");
    key(&window, Key::Return);
    require(
        ui.get_renaming() && !ui.get_rename_saving() && !ui.get_rename_error().is_empty(),
        "blank name accepted",
    )?;
    key(&window, Key::Escape);
    require(
        !ui.get_renaming() && ui.get_sessions() == rows,
        "cancel rename",
    )?;
    window.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(453., 171.),
    });
    preview(&window, output, "archive-hover.png")?;
    click(&window, 453., 171.);
    require(
        ui.get_archiving_id() == second.key && ui.get_active_id() == first.key,
        "one click starts archive without opening the row",
    )?;
    preview(&window, output, "archiving.png")?;
    click(&window, 453., 171.);
    require(
        ui.get_archiving_id() == second.key
            && ui.get_sessions().row_count() == 24
            && ui.get_active_id() == first.key,
        "duplicate click cannot open a pending row",
    )?;
    action("chat", &second.key);
    require(
        ui.get_active_id() == first.key,
        "pending row opened through the chat action",
    )?;
    let events = app.borrow().events.clone();
    events.send(crate::Update::Archived(
        second.key.to_string(),
        Err("模拟失败".into()),
    ))?;
    app.borrow_mut().poll(&ui);
    require(
        ui.get_notice() == "模拟失败"
            && ui.get_archiving_id().is_empty()
            && ui.get_sessions().row_count() == 24,
        "failed archive keeps the row and reports the error",
    )?;
    action("dismiss", "");
    // A running row swaps its spinner for the action in the same spot.
    window.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(453., 239.),
    });
    preview(&window, output, "archive-running.png")?;
    let hovered = frame(&window)?;
    clock.set(580);
    let advanced = frame(&window)?;
    let row_pixels = 218 * 480 * 3..260 * 480 * 3;
    require(
        hovered.as_bytes()[row_pixels.clone()] == advanced.as_bytes()[row_pixels],
        "running indicator still animating behind the archive action",
    )?;
    click(&window, 453., 239.);
    click(&window, 453., 103.);
    require(
        ui.get_archiving_id() == third.key && ui.get_active_id() == first.key,
        "one click archives the running row without opening it or accepting a second target",
    )?;
    events.send(crate::Update::Archived(
        third.key.to_string(),
        Err("模拟失败".into()),
    ))?;
    app.borrow_mut().poll(&ui);
    action("dismiss", "");
    require(
        ui.get_archiving_id().is_empty() && rows.row_data(2).is_some_and(|r| r.running),
        "failed archive must preserve activity on the running row",
    )?;
    let layout = (ui.get_chat_left(), ui.get_chat_top());
    require(
        layout.0 == ui.get_left() + 1. && layout.1 == 52.,
        "conversation hit area",
    )?;
    for (y, expected) in [(246., &third.key), (104., &first.key)] {
        click(&window, 240., y);
        require(
            ui.get_active_id() == *expected
                && !app.borrow().user_fold
                && (ui.get_chat_left(), ui.get_chat_top()) == layout,
            "switch sessions without moving or collapsing the pane",
        )?;
    }
    let unfiltered = project_pixels(&window, &ui)?;
    click(&window, 76., 107.);
    require(
        ui.get_sessions().iter().filter(|r| r.running).count() == 1,
        "activity in filtered project",
    )?;
    require(
        ui.get_filter_title() == first.project
            && ui.get_project_filter()
            && ui.get_sessions().row_count() == 3,
        "actual project row click",
    )?;
    click(&window, 76., 26.);
    require(
        ui.get_filter_title() == "全部" && ui.get_sessions().row_count() == 24,
        "fixed All button restores all chats",
    )?;
    click(&window, 78., 178.);
    require(
        ui.get_filtered()
            && ui.get_filter_title() == studio.label
            && ui.get_sessions().row_count() == 8,
        "section title and visible chat count",
    )?;
    require(
        project_pixels(&window, &ui)? == unfiltered,
        "section filter changed the project list appearance",
    )?;
    preview(&window, output, "selected.png")?;
    ui.set_active_id(third.key.clone());
    click(&window, 348., 26.);
    require(
        ui.get_active_id().is_empty()
            && ui.get_notice().is_empty()
            && ui.get_filter_title() == studio.label
            && !ui.get_searching(),
        "new conversation in section view",
    )?;
    click(&window, 218., 26.);
    require(
        ui.get_filter_title() == studio.label && ui.get_sessions().row_count() == 8,
        "the chat column title must not reset the filter",
    )?;
    click(&window, 19., 178.);
    preview(&window, output, "folded.png")?;
    require(
        ui.get_folders().row_count() == 10
            && ui.get_filter_title() == studio.label
            && ui.get_sessions().row_count() == 8,
        "folding a section changed the current scope",
    )?;
    click(&window, 19., 178.);
    require(ui.get_folders().row_count() == 14, "actual unfolding click")?;
    click(&window, 78., 215.);
    require(
        ui.get_filtered()
            && ui.get_filter_title() == project.label
            && ui.get_sessions().row_count() == 2
            && ui
                .get_sessions()
                .iter()
                .all(|row| row.project == project.label),
        "project title and scoped chat count",
    )?;
    require(
        project_pixels(&window, &ui)? == unfiltered,
        "project filter changed the row background, font or rail",
    )?;
    preview(&window, output, "project.png")?;
    let active = ui.get_active_id();
    let original = app.borrow().state.catalog.clone();
    window.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(139., 215.),
    });
    preview(&window, output, "project-hover.png")?;
    click(&window, 139., 215.);
    require(ui.get_renaming(), "project rename button")?;
    key(&window, "春");
    key(&window, "季");
    key(&window, Key::Return);
    require(
        !ui.get_renaming()
            && ui.get_active_id() == active
            && ui.get_filter_title() == "春季"
            && ui
                .get_folders()
                .iter()
                .any(|row| row.key == project.key && row.label == "春季")
            && ui.get_sessions().row_count() == 2
            && ui.get_sessions().iter().all(|row| row.project == "春季")
            && app.borrow().state.catalog == original,
        "project rename changed the underlying catalog or missed a label",
    )?;
    {
        let mut c = app.borrow_mut();
        c.state.apply_catalog(original);
        c.state.draw(&ui);
    }
    ui.invoke_search();
    for query in ["春季", project.label.as_str()] {
        ui.set_query(query.into());
        action("search", query);
        require(
            ui.get_sessions().row_count() == 2,
            "project search after refresh",
        )?;
    }
    ui.invoke_back();
    pointer_click(&window, 78., 215., PointerEventButton::Right);
    require(ui.get_renaming(), "right click project rename")?;
    preview(&window, output, "project-rename.png")?;
    click(&window, 375., 305.);
    key(&window, Key::Return);
    require(
        !ui.get_renaming()
            && ui.get_filter_title() == project.label
            && app.borrow().state.prefs.project_names.is_empty(),
        "restore original project name",
    )?;
    ui.invoke_search();
    ui.set_query("邀请页".into());
    action("search", "邀请页");
    require(
        ui.get_searching() && ui.get_sessions().row_count() == 1,
        "search within the current project",
    )?;
    click(&window, 76., 26.);
    require(
        !ui.get_searching()
            && ui.get_query().is_empty()
            && ui.get_filter_title() == "全部"
            && ui.get_sessions().row_count() == 24,
        "All clears search and project scope together",
    )?;
    ui.set_active_id(first.key.clone());
    click(&window, 348., 26.);
    require(
        ui.get_active_id().is_empty() && ui.get_notice().is_empty() && !ui.get_searching(),
        "new conversation in All view",
    )?;
    // Watch the action callback even when a command has no visible effect.
    let invoked = Rc::new(std::cell::Cell::new(false));
    let seen = invoked.clone();
    ui.on_action(move |_, _| seen.set(true));
    for modifier in [Key::Control, Key::Meta] {
        let text: slint::SharedString = modifier.into();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        for letter in ["k", "f", "n", "m", "r"] {
            key(&window, letter);
            require(
                !ui.get_searching() && !invoked.get(),
                "modifier chord triggered a pane command",
            )?;
        }
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }
    for code in [Key::F5, Key::DownArrow, Key::UpArrow, Key::Return] {
        key(&window, code);
        require(
            !invoked.get() && ui.get_active_id().is_empty(),
            "key triggered a pane action or selected a chat",
        )?;
    }
    crate::bind(&ui, app.clone());
    ui.set_active_id(first.key.clone());
    click(&window, 383., 26.);
    require(ui.get_searching(), "actual search icon click")?;
    key(&window, "登");
    key(&window, "录");
    require(
        ui.get_query() == "登录" && ui.get_sessions().row_count() == 3,
        "search text input",
    )?;
    key(&window, Key::Return);
    key(&window, Key::Escape);
    require(
        ui.get_active_id() == first.key && ui.get_searching() && ui.get_query() == "登录",
        "Return opened a search result or Escape closed search",
    )?;
    click(&window, 451., 26.);
    key(&window, "x");
    require(
        !ui.get_searching() && ui.get_query().is_empty() && ui.get_sessions().row_count() == 24,
        "search close button",
    )?;
    click(&window, 418., 26.);
    require(
        ui.get_settings() && ui.get_chat_left() < 0.,
        "actual preferences click",
    )?;
    key(&window, Key::Escape);
    require(ui.get_settings(), "Escape closed settings")?;
    click(&window, 448., 21.);
    require(!ui.get_settings(), "settings Done button")?;
    click(&window, 458., 26.);
    require(app.borrow().user_fold, "actual minimize click")?;
    action("expand", "");
    let left = ui.get_left();
    ui.invoke_resize_pane(208.0);
    require(ui.get_left() == 208.0, "splitter resize")?;
    ui.invoke_resize_pane(0.0);
    require(ui.get_left() == left, "splitter reset")?;
    action("group", &studio.key);
    require(
        ui.get_filter_title() == studio.label && ui.get_sessions().row_count() == 8,
        "group filter",
    )?;
    action("project", &project.key);
    require(
        ui.get_filter_title() == project.label && ui.get_sessions().row_count() == 2,
        "project filter",
    )?;
    action("fold", &studio.key);
    require(
        ui.get_folders().row_count() == 10
            && ui.get_sessions().row_count() == 2
            && ui.get_filter_title() == project.label,
        "independent project folding",
    )?;
    action("fold", &studio.key);
    action("all", "");
    require(
        ui.get_folders().row_count() == 14
            && ui.get_sessions().row_count() == 24
            && ui.get_filter_title() == "全部",
        "restore all",
    )?;

    action("palette", &studio.key);
    require(
        ui.get_picker_name() == studio.label && ui.get_swatches().row_count() == 9,
        "color picker",
    )?;
    preview(&window, output, "palette.png")?;
    action("color", "purple");
    require(
        ui.get_folders()
            .row_data(3)
            .is_some_and(|p| p.accent != studio.accent)
            && ui
                .get_sessions()
                .row_data(2)
                .is_some_and(|c| c.marker != third.marker),
        "coordinated section colors",
    )?;
    action("palette", &studio.key);
    action("color", "");
    require(
        ui.get_folders()
            .row_data(3)
            .is_some_and(|p| p.accent == studio.accent),
        "restore automatic color",
    )?;

    ui.invoke_search();
    ui.set_query("邀请页".into());
    action("search", "邀请页");
    require(
        ui.get_sessions().row_count() == 1
            && ui
                .get_sessions()
                .row_data(0)
                .is_some_and(|c| c.key == third.key && c.running),
        "search keeps activity attached to its thread",
    )?;
    ui.set_query("登录".into());
    action("search", "登录");
    require(
        ui.get_searching()
            && ui.get_sessions().row_count() == 3
            && !ui.get_sessions().iter().any(|c| c.running),
        "title search",
    )?;
    preview(&window, output, "search.png")?;
    ui.set_query("数据看板".into());
    action("search", "数据看板");
    require(ui.get_sessions().row_count() == 2, "project search")?;
    ui.invoke_back();
    require(
        !ui.get_searching() && ui.get_query().is_empty() && ui.get_sessions().row_count() == 24,
        "close and clear search",
    )?;

    // Synthetic status changes exercise the badge and settings. Never query
    // GitHub or start an update from the offline UI checks.
    require(
        ui.get_app_version() == crate::updates::CURRENT,
        "displayed version mismatch",
    )?;
    action("check-update", "");
    require(
        !ui.get_update_busy(),
        "offline checks attempted a live update",
    )?;
    let newest = crate::updates::Release {
        version: semver::Version::new(2, 5, 0),
        digest: Some("a".repeat(64)),
    };
    use crate::updates::Check as ReleaseCheck;
    events.send(crate::Update::ReleaseChecked(Ok(ReleaseCheck::Available(
        newest.clone(),
    ))))?;
    app.borrow_mut().poll(&ui);
    require(
        ui.get_update_available() && !ui.get_update_busy() && ui.get_update_label() == "更新并重启",
        "new release indicator or action missing",
    )?;
    preview(&window, output, "update-badge.png")?;
    ui.set_settings(true);
    preview(&window, output, "update-ready.png")?;
    resize(210, 480);
    preview(&window, output, "update-narrow.png")?;
    resize(480, 716);
    action("install-update", "");
    require(!ui.get_update_busy(), "demo must not install anything")?;
    // Simulate a failed launch without swapping files or opening a new app.
    app.borrow_mut().restarting = true;
    ui.set_update_busy(true);
    events.send(crate::Update::Restarted(Err("模拟启动失败")))?;
    app.borrow_mut().poll(&ui);
    require(
        !app.borrow().restarting
            && !ui.get_update_busy()
            && ui.get_update_label() == "查看发布页"
            && ui.get_notice() == "模拟启动失败",
        "failed relaunch must return to the working pane with a manual update option",
    )?;
    action("dismiss", "");
    let checked_at = std::time::Instant::now();
    events.send(crate::Update::ReleaseChecked(Ok(
        ReleaseCheck::PendingAsset,
    )))?;
    app.borrow_mut().poll(&ui);
    require(
        !ui.get_update_available()
            && ui.get_update_label().is_empty()
            && ui.get_update_status() == "暂无可用更新"
            && app.borrow().release.is_none()
            && app.borrow().next_release_check >= checked_at + Duration::from_secs(300)
            && app.borrow().next_release_check
                <= std::time::Instant::now() + Duration::from_secs(300),
        "missing package must clear the badge and action and schedule a recheck",
    )?;
    events.send(crate::Update::ReleaseChecked(Ok(ReleaseCheck::Available(
        newest,
    ))))?;
    app.borrow_mut().poll(&ui);
    require(
        ui.get_update_available() && ui.get_update_label() == "更新并重启",
        "the same version must be offered once its package is ready",
    )?;
    events.send(crate::Update::ReleaseChecked(Err(())))?;
    app.borrow_mut().poll(&ui);
    require(
        !ui.get_update_available()
            && ui.get_update_label().is_empty()
            && !ui.get_update_busy()
            && ui.get_update_status().contains("失败"),
        "failed check must not leave a stale download action",
    )?;
    events.send(crate::Update::ReleaseChecked(Ok(ReleaseCheck::Current)))?;
    app.borrow_mut().poll(&ui);
    require(
        !ui.get_update_available() && ui.get_update_label().is_empty(),
        "current version kept upgrade button",
    )?;
    preview(&window, output, "settings.png")?;
    // Match the 125% Windows sidebar, with the update service still busy.
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.25 });
    app.borrow_mut().size(&ui, 586. / 1.25);
    window.set_size(PhysicalSize::new(586, 1084));
    ui.set_follow_enabled(true);
    ui.set_update_busy(true);
    ui.set_update_status("正在检查更新…".into());
    let _ = frame(&window)?;
    clock.set(clock.get() + 200);
    platform::update_timers_and_animations();
    preview(&window, output, "settings-checking.png")?;
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1. });
    resize(480, 716);
    ui.set_update_busy(false);
    ui.set_update_status("已是最新版本".into());
    {
        let mut c = app.borrow_mut();
        c.state.palette = theme.palette(false);
        c.state.palette_to_ui(&ui);
    }
    preview(&window, output, "settings-light.png")?;
    {
        let mut c = app.borrow_mut();
        c.state.palette = theme.palette(true);
        c.state.palette_to_ui(&ui);
    }
    ui.set_follow_enabled(false);
    require(
        ui.get_sessions()
            .row_data(0)
            .is_some_and(|c| c.key == first.key && c.running),
        "settings must preserve newest-first order and activity",
    )?;
    action("follow", "");
    require(ui.get_follow_enabled(), "synthetic follow setting")?;
    action("chat", &first.key);
    require(
        !app.borrow().user_fold,
        "opening a thread keeps the pane expanded",
    )?;
    action("follow", "");
    require(!ui.get_follow_enabled(), "synthetic follow disabled")?;
    ui.invoke_back();

    resize(296, 620);
    require(
        ui.get_narrow() && !ui.get_showing_projects(),
        "single-column layout",
    )?;
    preview(&window, output, "narrow.png")?;
    click(&window, 19.0, 26.0);
    require(
        ui.get_showing_projects() && ui.get_chat_left() < 0.,
        "show projects in narrow layout",
    )?;
    preview(&window, output, "narrow-projects.png")?;
    click(&window, 250., 215.);
    require(ui.get_renaming(), "narrow project rename")?;
    key(&window, " ");
    key(&window, Key::Return);
    require(
        !ui.get_rename_error().is_empty(),
        "blank project name accepted",
    )?;
    key(&window, Key::Escape);
    require(
        !ui.get_renaming() && ui.get_showing_projects(),
        "cancel project rename",
    )?;
    let narrow_rows = project_pixels(&window, &ui)?;
    for (y, label, count) in [(178., &studio.label, 8), (215., &project.label, 2)] {
        click(&window, 78., y);
        require(
            !ui.get_showing_projects()
                && ui.get_filter_title() == *label
                && ui.get_sessions().row_count() == count,
            "narrow chooser did not return to the selected scope",
        )?;
        click(&window, 19., 26.);
        require(
            project_pixels(&window, &ui)? == narrow_rows,
            "narrow chooser styles changed after filtering",
        )?;
    }
    click(&window, 70., 26.);
    require(
        !ui.get_showing_projects()
            && ui.get_filter_title() == "全部"
            && ui.get_sessions().row_count() == 24,
        "narrow All button restores the conversation list",
    )?;
    click(&window, 19., 26.);
    ui.invoke_back();
    require(!ui.get_showing_projects(), "return to sessions")?;

    resize(210, 480);
    window.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(183., 171.),
    });
    preview(&window, output, "archive-narrow.png")?;
    click(&window, 183., 171.);
    require(
        ui.get_archiving_id() == second.key,
        "narrow one-click archive target",
    )?;
    events.send(crate::Update::Archived(
        second.key.to_string(),
        Err("模拟失败".into()),
    ))?;
    app.borrow_mut().poll(&ui);
    action("dismiss", "");
    // The filter label is resolved from live project metadata. It can change
    // independently of selection, and disappears if that project is removed.
    let original = app.borrow().state.catalog.clone();
    let long_name = "非常长的中文项目名称 / Project 2027";
    action("project", &project.key);
    action("rename-project", &project.key);
    require(ui.get_renaming(), "start rename before catalog refresh")?;
    {
        let mut changed = original.clone();
        changed
            .projects
            .iter_mut()
            .find(|p| p.id == project.key.as_str())
            .unwrap()
            .name = long_name.into();
        events.send(crate::Update::Catalog(Ok(changed)))?;
        app.borrow_mut().poll(&ui);
    }
    require(
        !ui.get_renaming(),
        "native name changed during project rename",
    )?;
    resize(210, 480);
    require(ui.get_filter_title() == long_name, "renamed project label")?;
    preview(&window, output, "narrow-long.png")?;
    click(&window, 139., 26.);
    require(ui.get_searching(), "long label blocks search")?;
    ui.invoke_back();
    action("rename-project", &project.key);
    require(ui.get_renaming(), "start rename before project removal")?;
    events.send(crate::Update::Catalog(Ok(Catalog::default())))?;
    {
        let mut controller = app.borrow_mut();
        controller.poll(&ui);
        require(
            !ui.get_renaming() && !ui.get_filtered() && ui.get_filter_title() == "全部",
            "removed project filter",
        )?;
        controller.state.apply_catalog(original);
        controller.state.draw(&ui);
    }
    resize(480, 716);
    let original = app.borrow().state.catalog.clone();
    let projects_only = Catalog {
        projects: original.projects.clone(),
        chats: Vec::new(),
        waiting_for_workspace: true,
    };
    {
        let mut controller = app.borrow_mut();
        controller.state.apply_catalog(projects_only);
        controller.state.draw(&ui);
    }
    require(
        ui.get_folders().row_count() == 14 && ui.get_sessions().row_count() == 0,
        "project list available while waiting for the desktop",
    )?;
    click(&window, 78., 178.);
    require(
        ui.get_filter_title() == studio.label,
        "startup must not block filters",
    )?;
    preview(&window, output, "projects-only.png")?;
    click(&window, 418., 26.);
    require(ui.get_settings(), "startup must not block settings")?;
    ui.invoke_back();
    {
        let mut controller = app.borrow_mut();
        controller.state.apply_catalog(original);
        controller.state.draw(&ui);
    }
    require(
        ui.get_filter_title() == studio.label && ui.get_sessions().row_count() == 8,
        "filter lost when chats synced automatically",
    )?;

    // Verify the toolbar and row dispatch different targets without opening
    // a real conversation. Use the output directory as a valid local folder.
    let dir = output.canonicalize()?.to_string_lossy().into_owned();
    {
        let mut c = app.borrow_mut();
        let mut sample = c.state.catalog.clone();
        let original_id = std::mem::replace(&mut sample.projects[0].id, dir.clone());
        for chat in &mut sample.chats {
            if chat.project_id == original_id {
                chat.project_id.clone_from(&dir);
            }
        }
        c.state.apply_catalog(sample);
        c.state.draw(&ui);
    }
    ui.set_active_id(third.key.clone());
    click(&window, 164., 107.);
    require(
        ui.get_active_id().is_empty()
            && ui.get_notice().is_empty()
            && ui.get_filter_title() == studio.label,
        "new button on another project row",
    )?;
    // Stay on the unsent composer through several directory refreshes.
    // A user can leave the draft by choosing an existing chat at any time.
    let mut draft_catalog = app.borrow().state.catalog.clone();
    for _ in 0..3 {
        draft_catalog.chats[0].updated_at += 1;
        events.send(crate::Update::Catalog(Ok(draft_catalog.clone())))?;
        app.borrow_mut().poll(&ui);
        require(
            !ui.get_waiting_for_workspace()
                && ui.get_active_id().is_empty()
                && ui.get_filter_title() == studio.label
                && ui.get_sessions().row_count() == 8,
            "unsent draft lost the existing session list",
        )?;
    }
    let existing = ui.get_sessions().row_data(0).ok_or("draft session list")?;
    action("chat", &existing.key);
    require(
        ui.get_active_id() == existing.key,
        "cannot leave an unsent draft",
    )?;
    click(&window, 76., 107.);
    require(
        ui.get_filter_title() == first.project,
        "select a valid local folder",
    )?;
    ui.set_active_id(first.key.clone());
    resize(210, 480);
    click(&window, 111., 26.);
    require(
        ui.get_active_id().is_empty()
            && ui.get_notice().is_empty()
            && ui.get_filter_title() == first.project
            && !ui.get_searching(),
        "narrow new button targets selected project",
    )?;
    action("all", "");
    require(
        ui.get_sessions().row_count() == 24,
        "project path change lost sessions",
    )?;
    ui.set_active_id(second.key.clone());
    let revision = app.borrow().catalog_revision;
    publish(revision, &[second.key.as_str()]);
    click(&window, 154., 171.);
    require(ui.get_renaming(), "narrow rename target")?;
    preview(&window, output, "rename-narrow.png")?;
    key(&window, "新");
    key(&window, "名");
    key(&window, Key::Return);
    app.borrow_mut().poll(&ui);
    require(
        !ui.get_renaming()
            && ui.get_active_id() == second.key
            && ui
                .get_sessions()
                .row_data(1)
                .is_some_and(|row| row.key == second.key && row.title == "新名" && row.running),
        "rename changed selection, ordering or activity",
    )?;
    ui.invoke_search();
    ui.set_query("新名".into());
    action("search", "新名");
    require(
        ui.get_sessions().row_count() == 1,
        "renamed title not searchable",
    )?;
    click(&window, 154., 103.);
    require(ui.get_renaming(), "rename from search results")?;
    key(&window, "改");
    click(&window, 158., 278.);
    app.borrow_mut().poll(&ui);
    require(
        !ui.get_renaming()
            && ui.get_searching()
            && ui.get_query() == "新名"
            && ui.get_sessions().row_count() == 0,
        "save button did not reapply the search filter",
    )?;
    ui.invoke_back();
    require(
        ui.get_sessions()
            .iter()
            .any(|r| r.key == second.key && r.running),
        "running archive success fixture",
    )?;
    action("archive", &second.key);
    events.send(crate::Update::Archived(second.key.to_string(), Ok(())))?;
    app.borrow_mut().poll(&ui);
    require(
        ui.get_sessions().row_count() == 23
            && ui.get_active_id().is_empty()
            && !ui.get_sessions().iter().any(|r| r.key == second.key),
        "successful archive removes only its row",
    )?;
    let next = ui
        .get_sessions()
        .iter()
        .find(|r| !r.running)
        .ok_or("next archive target")?;
    action("archive", &next.key);
    require(
        ui.get_archiving_id().is_empty(),
        "double-click archived a second row",
    )?;
    action("dismiss", "");
    // A projectless row has an empty key. Its pencil must not be confused
    // with the toolbar action, which would use the currently selected folder.
    resize(480, 716);
    {
        let mut c = app.borrow_mut();
        let mut data = c.state.catalog.clone();
        data.projects.insert(
            0,
            Project {
                name: "无项目".into(),
                ..Project::default()
            },
        );
        data.chats[0].project_id.clear();
        c.state.apply_catalog(data);
        c.state.draw(&ui);
    }
    action("project", &dir);
    action("rename-project", "");
    require(!ui.get_renaming(), "projectless row can be renamed")?;
    let routed = Rc::new(std::cell::Cell::new(false));
    let observed = routed.clone();
    ui.on_action(move |kind, id| observed.set(kind == "new-standalone" && id.is_empty()));
    click(&window, 164., 69.);
    require(
        routed.get(),
        "projectless row must always open a standalone chat",
    )?;
    crate::bind(&ui, app.clone());
    click(&window, 76., 69.);
    require(
        ui.get_filter_title() == "无项目",
        "projectless folder selection",
    )?;
    ui.set_active_id(first.key.clone());
    click(&window, 348., 26.);
    require(
        ui.get_active_id().is_empty()
            && ui.get_filter_title() == "无项目"
            && ui.get_notice().is_empty(),
        "standalone toolbar in the projectless filter",
    )?;
    action("collapse", "");
    require(app.borrow().user_fold, "collapse callback")?;
    ui.set_compact(true);
    require(ui.get_chat_left() < 0., "edge tab stays focusable")?;
    window.set_size(PhysicalSize::new(38, 58));
    preview(&window, output, "compact.png")?;
    click(&window, 19.0, 29.0);
    require(!app.borrow().user_fold, "expand tab click")?;
    ui.hide()?;
    Ok(())
}

pub fn run(output: &Path) -> Result<(), Box<dyn Error>> {
    fs::create_dir_all(output)?;
    let report = output.join("check.txt");
    match exercise(output) {
        Ok(()) => {
            fs::write(report, concat!(
                "PASS · Slint software renderer, synthetic data only\n",
                "11 projects, 3 sections, 24 sessions, local clock and day labels\n",
                "Selection, splitter, filters, folding, colors, search and settings passed\n",
                "Former key bindings inactive, typing and mouse search controls passed\n",
                "Follow setting, session opening and automatic workspace sync passed\n",
                "Opaque and translucent sidebar backgrounds, text and accent passed\n",
                "Activity, question and project indicators, motion, completion, scope isolation and newest-first order passed\n",
                "Filter titles, passive chat header, unchanged project styling and All reset passed\n",
                "New chat toolbar, standalone and project row actions in wide and narrow views passed\n",
                "Project rename, search, refresh, cancel and original name restoration passed\n",
                "Idle and running one-click archive, duplicate guard, failure and success passed\n",
                "Rename, blank input, cancellation, search and active conversation passed\n",
                "Update badge, version and release actions passed offline\n",
                "Expanded 480x716, narrow 296x620 and 210x480, compact 38x58, thirty-one PNG previews\n"
            ))?;
            Ok(())
        }
        Err(error) => {
            fs::write(report, format!("FAIL · {error}\n"))?;
            Err(error)
        }
    }
}
