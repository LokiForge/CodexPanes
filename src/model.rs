use crate::{
    appearance::{blend, Palette as ThemeColors, SWATCHES},
    catalog::activity::{Activity, Status},
    catalog::{Catalog, Project},
    preferences::Preferences,
    Chat, Entry, Panel, Swatch,
};
use chrono::{DateTime, Datelike, Local, NaiveDate};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use slint::{Color, Model, ModelRc, VecModel};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

fn color(c: u32) -> Color {
    Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}
fn model<T: 'static + Clone>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

#[derive(Clone, PartialEq, Debug, Default)]
pub enum Filter {
    #[default]
    All,
    Section(String),
    Project(String),
}

#[derive(Debug, PartialEq)]
pub enum Destination {
    Link(String),
    Standalone,
}

impl Filter {
    fn accepts(&self, project: &Project) -> bool {
        match self {
            Self::All => true,
            Self::Section(key) => key == &project.section_id,
            Self::Project(id) => id == &project.id,
        }
    }

    fn title<'a>(&self, projects: &'a [Project]) -> &'a str {
        match self {
            Self::All => return "全部",
            Self::Section(id) => projects
                .iter()
                .find(|p| &p.section_id == id)
                .map(|p| p.section_name.as_str()),
            Self::Project(id) => projects
                .iter()
                .find(|p| &p.id == id)
                .map(|p| p.name.as_str()),
        }
        .filter(|s| !s.is_empty())
        .unwrap_or("会话")
    }
}

pub struct State {
    pub prefs: Preferences,
    pub catalog: Catalog,
    activity: Activity,
    pub filter: Filter,
    pub palette: ThemeColors,
    pub picker: String,
    pub scale: f64,
    pub today: NaiveDate,
}

const AUTO: [&str; 8] = [
    "blue", "orange", "purple", "pink", "green", "red", "yellow", "cyan",
];
impl State {
    pub fn new(prefs: Preferences, palette: ThemeColors) -> Self {
        Self {
            prefs,
            palette,
            catalog: Catalog::default(),
            activity: Activity::new(),
            filter: Filter::All,
            picker: String::new(),
            scale: 1.,
            today: Local::now().date_naive(),
        }
    }
    pub fn apply_catalog(&mut self, data: Catalog) {
        if !data.projects.iter().any(|p| self.filter.accepts(p)) {
            self.filter = Filter::All;
        }
        let mut used = HashSet::new();
        for project in &data.projects {
            let id = &project.section_id;
            if !id.starts_with("custom:") {
                continue;
            }
            let auto = &mut self.prefs.auto_colors;
            if !auto.contains_key(id) {
                let k = AUTO
                    .iter()
                    .copied()
                    .find(|k| !used.contains(*k) && !auto.values().any(|c| c == k))
                    .or_else(|| AUTO.iter().copied().find(|k| !used.contains(*k)))
                    .unwrap_or(AUTO[auto.len() % AUTO.len()]);
                auto.insert(id.clone(), k.into());
            }
            used.insert(
                self.prefs
                    .section_colors
                    .get(id)
                    .unwrap_or(&auto[id])
                    .clone(),
            );
        }
        if !self.activity.is_empty() {
            self.activity.retain(|id, _| {
                !data.waiting_for_workspace
                    && data.chats.iter().any(|c| {
                        &c.id == id
                            && self
                                .catalog
                                .chats
                                .iter()
                                .any(|old| old.id == c.id && old.history_id == c.history_id)
                    })
            });
        }
        self.catalog = data;
    }

    // Project indicators reflect the entire scoped catalog, even when the
    // conversation with the question is filtered out of the right column.
    fn waiting_projects(&self) -> HashSet<&str> {
        self.catalog
            .chats
            .iter()
            .filter(|c| self.activity.get(&c.id) == Some(&Status::Waiting))
            .map(|c| c.project_id.as_str())
            .collect()
    }

    // Update both models in place to preserve selection and scroll position.
    pub fn set_activity(&mut self, ui: &Panel, activity: Activity) {
        if self.activity == activity {
            return;
        }
        self.activity = activity;
        let sessions = ui.get_sessions();
        for (index, mut row) in sessions.iter().enumerate() {
            let status = self.activity.get(row.key.as_str());
            let running = status == Some(&Status::Running);
            let waiting = status == Some(&Status::Waiting);
            if row.running != running || row.waiting != waiting {
                row.running = running;
                row.waiting = waiting;
                sessions.set_row_data(index, row);
            }
        }
        let projects = self.waiting_projects();
        let sections: HashSet<_> = self
            .catalog
            .projects
            .iter()
            .filter(|p| projects.contains(p.id.as_str()))
            .map(|p| p.section_id.as_str())
            .collect();
        let entries = ui.get_folders();
        for (index, mut row) in entries.iter().enumerate() {
            let waiting = if row.section {
                row.folded && sections.contains(row.key.as_str())
            } else {
                projects.contains(row.key.as_str())
            };
            if row.waiting != waiting {
                row.waiting = waiting;
                entries.set_row_data(index, row);
            }
        }
    }
    fn paint(&self, id: &str) -> (&'static str, u32) {
        let key = self
            .prefs
            .section_colors
            .get(id)
            .or_else(|| self.prefs.auto_colors.get(id))
            .map(String::as_str)
            .unwrap_or(match id {
                "projects" => "cyan",
                "pinned" => "yellow",
                _ => "gray",
            });
        let s = SWATCHES.iter().find(|s| s.0 == key).unwrap_or(&SWATCHES[0]);
        (s.0, if self.palette.dark { s.2 } else { s.3 })
    }
    fn folded(&self, p: &Project) -> bool {
        !p.section_id.is_empty()
            && self
                .prefs
                .section_folds
                .get(&p.section_id)
                .copied()
                .unwrap_or(p.collapsed)
    }
    pub fn toggle_group(&mut self, key: &str) {
        if let Some(p) = self.catalog.projects.iter().find(|p| p.section_id == key) {
            self.prefs
                .section_folds
                .insert(key.to_owned(), !self.folded(p));
        }
    }
    pub fn choose_color(&mut self, key: &str) {
        if self.picker.is_empty() {
            return;
        }
        if key.is_empty() {
            self.prefs.section_colors.remove(&self.picker);
        } else if SWATCHES.iter().any(|s| s.0 == key) {
            self.prefs
                .section_colors
                .insert(self.picker.clone(), key.into());
        }
        self.picker.clear();
    }
    pub fn palette_to_ui(&self, ui: &Panel) {
        let p = &self.palette;
        #[cfg(target_os = "macos")]
        ui.set_material_tint(
            p.material_tint
                .map(|(rgb, alpha)| Color::from_argb_encoded((u32::from(alpha) << 24) | rgb))
                .unwrap_or_default(),
        );
        ui.set_p(crate::Palette {
            bg: color(p.bg),
            ink: color(p.ink),
            accent: color(p.accent),
            on_accent: color(p.on_accent),
            sub: color(p.sub),
            muted: color(p.muted),
            field: color(p.field),
            line: color(p.line),
            hover: color(p.hover),
            selected: color(p.selected),
            soft: color(p.soft),
            dark: p.dark,
            scale: self.scale as f32,
        });
    }
    pub fn show_picker(&self, ui: &Panel) {
        let Some(project) = self
            .catalog
            .projects
            .iter()
            .find(|p| !self.picker.is_empty() && p.section_id == self.picker)
        else {
            ui.set_picker_name("".into());
            return;
        };
        ui.set_picker_name(project.section_name.as_str().into());
        let chosen = self.paint(&self.picker).0;
        ui.set_swatches(model(
            SWATCHES
                .iter()
                .map(|&(key, label, dark, light)| Swatch {
                    key: key.into(),
                    label: label.into(),
                    ink: color(if self.palette.dark { dark } else { light }),
                    chosen: chosen == key,
                })
                .collect(),
        ));
    }
    pub fn projects(&self, ui: &Panel) {
        let waiting = self.waiting_projects();
        let mut groups = Vec::<(&str, Vec<&Project>)>::new();
        let mut indices = HashMap::<&str, usize>::new();
        for p in &self.catalog.projects {
            let id = p.section_id.as_str();
            let i = *indices.entry(id).or_insert_with(|| {
                groups.push((id, Vec::new()));
                groups.len() - 1
            });
            groups[i].1.push(p);
        }
        let mut list = vec![];
        for (id, group) in groups {
            let header = group[0];
            let grouped = !id.is_empty();
            let folded = self.folded(header);
            let accent = self.paint(id).1;
            let tint = |a| color(blend(self.palette.bg, accent, a));
            let base = Entry {
                grouped,
                folded,
                accent: color(accent),
                band: tint(if self.palette.dark { 0.15 } else { 0.105 }),
                hover: tint(if self.palette.dark { 0.22 } else { 0.16 }),
                rail: tint(0.76),
                ..Default::default()
            };
            if grouped {
                list.push(Entry {
                    key: id.into(),
                    label: header.section_name.as_str().into(),
                    section: true,
                    waiting: folded && group.iter().any(|p| waiting.contains(p.id.as_str())),
                    ..base.clone()
                });
            }
            if !folded {
                for p in group {
                    list.push(Entry {
                        key: p.id.as_str().into(),
                        label: p.name.as_str().into(),
                        cloud: p.is_chatgpt(),
                        waiting: waiting.contains(p.id.as_str()),
                        ..base.clone()
                    });
                }
            }
        }
        ui.set_folders(model(list));
    }
    pub fn conversations(&self, ui: &Panel) {
        // The title follows the catalog, even when the project is folded away.
        ui.set_filter_title(self.filter.title(&self.catalog.projects).into());
        ui.set_filtered(self.filter != Filter::All);
        ui.set_project_filter(matches!(self.filter, Filter::Project(_)));
        ui.set_cloud_project(matches!(&self.filter, Filter::Project(id)
            if self.catalog.projects.iter().any(|p| p.id == *id && p.is_chatgpt())));
        let keyword = ui.get_query().trim().to_lowercase();
        let allowed: HashMap<_, _> = self
            .catalog
            .projects
            .iter()
            .filter(|p| self.filter.accepts(p))
            .map(|p| (p.id.as_str(), p))
            .collect();
        let mut visible = vec![];
        let mut previous = None;
        // Preserve the catalog's newest-first order under every filter.
        for c in &self.catalog.chats {
            let Some(&p) = allowed.get(c.project_id.as_str()) else {
                continue;
            };
            if !keyword.is_empty()
                && !c.title.to_lowercase().contains(&keyword)
                && !p.name.to_lowercase().contains(&keyword)
            {
                continue;
            }
            let Some(utc) = DateTime::from_timestamp(c.updated_at, 0) else {
                continue;
            };
            let time = utc.with_timezone(&Local);
            let date = time.date_naive();
            let day = if previous == Some(date) {
                String::new()
            } else if date == self.today {
                "今天".into()
            } else if Some(date) == self.today.pred_opt() {
                "昨天".into()
            } else if date.year() == self.today.year() {
                date.format("%-m 月 %-d 日").to_string()
            } else {
                date.format("%Y 年 %-m 月 %-d 日").to_string()
            };
            previous = Some(date);
            let accent = self.paint(&p.section_id).1;
            visible.push(Chat {
                project_only: c.project_only,
                key: c.id.as_str().into(),
                running: self.activity.get(&c.id) == Some(&Status::Running),
                waiting: self.activity.get(&c.id) == Some(&Status::Waiting),
                title: c.title.replace(['\n', '\r'], " ").into(),
                project: p.name.as_str().into(),
                clock: time.format("%H:%M").to_string().into(),
                day: day.into(),
                marker: color(blend(
                    self.palette.bg,
                    accent,
                    if self.palette.dark { 0.83 } else { 0.88 },
                )),
            });
        }
        ui.set_sessions(model(visible));
    }
    pub fn draw(&self, ui: &Panel) {
        self.palette_to_ui(ui);
        self.projects(ui);
        self.conversations(ui);
        self.show_picker(ui);
        ui.set_waiting_for_workspace(self.catalog.waiting_for_workspace);
    }

    pub fn archive_target(&self, id: &str) -> Option<&crate::catalog::Chat> {
        if self.catalog.waiting_for_workspace {
            return None;
        }
        self.catalog
            .chats
            .iter()
            .find(|chat| chat.id == id && !chat.project_only)
    }
    pub fn destination(&self, kind: &str, key: &str) -> Result<Destination, &'static str> {
        if kind == "chat" {
            if !self.catalog.chats.iter().any(|row| row.id == key) {
                return Err("会话已移除，列表会自动刷新。");
            }
            let id = Uuid::parse_str(key).map_err(|_| "会话编号无效。")?;
            if id.is_nil() {
                return Err("会话编号无效。");
            }
            return Ok(Destination::Link(format!("codex://threads/{id}")));
        }
        // A bare new-thread link can inherit the client's previous project.
        // The explicit projectless row must also override any current filter.
        if kind == "new-standalone" {
            return Ok(Destination::Standalone);
        }
        let path = match (&self.filter, key) {
            (_, path) if !path.is_empty() => path,
            (Filter::Project(id), _) if !id.is_empty() => id.as_str(),
            (Filter::Section(_), _) => return Ok(Destination::Link("codex://threads/new".into())),
            _ => return Ok(Destination::Standalone),
        };
        if !self
            .catalog
            .projects
            .iter()
            .any(|p| p.id == path && !p.is_chatgpt())
            || !std::path::Path::new(path).is_absolute()
            || !std::path::Path::new(path).is_dir()
        {
            return Err("项目目录不可用，请确认本机路径。");
        }
        Ok(Destination::Link(format!(
            "codex://threads/new?path={}",
            utf8_percent_encode(path, NON_ALPHANUMERIC)
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_new_chat_never_inherits_the_previous_project() {
        let mut state = State::new(
            Preferences::default(),
            crate::appearance::Theme::default().palette(true),
        );
        let dir = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        state.catalog.projects.push(Project {
            id: dir.clone(),
            ..Project::default()
        });
        let link = Destination::Link(format!(
            "codex://threads/new?path={}",
            utf8_percent_encode(&dir, NON_ALPHANUMERIC)
        ));
        state.filter = Filter::Project(dir.clone());
        assert_eq!(state.destination("new", "").unwrap(), link);
        assert_eq!(
            state.destination("new-standalone", "").unwrap(),
            Destination::Standalone
        );
        for filter in [Filter::All, Filter::Project(String::new())] {
            state.filter = filter;
            assert_eq!(
                state.destination("new", "").unwrap(),
                Destination::Standalone
            );
            assert_eq!(state.destination("new", &dir).unwrap(), link);
        }
        state.filter = Filter::Section("projects".into());
        assert_eq!(
            state.destination("new", "").unwrap(),
            Destination::Link("codex://threads/new".into())
        );
        state.filter = Filter::Project("missing".into());
        assert!(state.destination("new", "").is_err());
        assert_eq!(state.destination("new", &dir).unwrap(), link);
    }
}
