use crate::appearance::SWATCHES;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Preferences {
    pub split_ratio: f64,
    pub project_names: BTreeMap<String, String>,
    pub section_folds: BTreeMap<String, bool>,
    pub section_colors: BTreeMap<String, String>,
    pub auto_colors: BTreeMap<String, String>,
}
pub fn location() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = PathBuf::from(env::var_os("LOCALAPPDATA")?);
    #[cfg(target_os = "macos")]
    let base = PathBuf::from(env::var_os("HOME")?).join("Library/Application Support");
    Some(base.join("CodexPanes/layout.json"))
}
impl Preferences {
    pub fn load() -> Self {
        let raw = location().and_then(|file| fs::read_to_string(file).ok());
        #[cfg(target_os = "macos")]
        let raw = raw.or_else(crate::platform::old_preferences);
        raw.map(|s| Self::decode(&s)).unwrap_or_default()
    }
    fn decode(raw: &str) -> Self {
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(raw) else {
            return Self::default();
        };
        let Some(obj) = value.as_object_mut() else {
            return Self::default();
        };
        obj.retain(|_, v| !v.is_null());
        let mut p = serde_json::from_value::<Self>(value.clone()).unwrap_or_default();
        if value.get("SplitRatio").is_none() {
            if let (Some(left), Some(width)) =
                (value["FolderWidth"].as_f64(), value["PanelWidth"].as_f64())
            {
                if left != 168. && left > 0. && left < width {
                    p.split_ratio = left / width;
                }
            }
        }
        if !(0.0..1.0).contains(&p.split_ratio) {
            p.split_ratio = 0.;
        }
        p.project_names.retain(|id, name| {
            !id.is_empty() && !name.trim().is_empty() && !name.contains(char::is_control)
        });
        for colors in [&mut p.section_colors, &mut p.auto_colors] {
            colors.retain(|_, name| SWATCHES.iter().any(|v| v.0 == name));
        }
        p
    }
    pub fn save(&self) -> io::Result<()> {
        let file = location().ok_or_else(|| io::Error::other("preferences folder unavailable"))?;
        self.save_to(&file)
    }
    fn save_to(&self, file: &Path) -> io::Result<()> {
        let folder = file
            .parent()
            .ok_or_else(|| io::Error::other("preferences folder unavailable"))?;
        fs::create_dir_all(folder)?;
        let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let res = (|| {
            serde_json::to_writer(&mut out, self)?;
            out.sync_all()?;
            drop(out);
            fs::rename(&tmp, file)
        })();
        if res.is_err() {
            let _ = fs::remove_file(tmp);
        }
        res
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_names_survive_reload_and_ignore_invalid_entries() {
        let prefs = Preferences::decode(
            r#"{"ProjectNames":{"d:/work/demo":"中文项目","":"无项目","/blank":" ","/bad":"a\nb"}}"#,
        );
        let saved = serde_json::to_string(&prefs).unwrap();
        let loaded = Preferences::decode(&saved);
        assert_eq!(loaded.project_names.len(), 1);
        assert_eq!(loaded.project_names["d:/work/demo"], "中文项目");
    }

    #[test]
    fn migrate() {
        let p = Preferences::decode(
            r#"{"PanelWidth":500,"FolderWidth":200,"FoldOnChat":true,"SectionColors":{"x":"pink"},"SectionFolds":{"x":true},"OldFirst":true}"#,
        );
        assert_eq!(p.split_ratio, 0.4);
        assert_eq!(p.section_colors["x"], "pink");
        assert!(p.section_folds["x"]);
        let text = serde_json::to_string(&p).unwrap();
        assert!(!text.contains("PanelWidth"));
        assert!(!text.contains("FoldOnChat"));
        assert!(!text.contains("OldFirst"));
        assert_eq!(Preferences::decode(&text).split_ratio, 0.4);
    }
}
