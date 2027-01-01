//! The desktop appearance hints are optional. Only retain validated theme values.
use std::env;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

pub const SWATCHES: [(&str, &str, u32, u32); 9] = [
    ("gray", "灰色", 0xbcc1ca, 0x555e69),
    ("blue", "蓝色", 0x8ab4f8, 0x185abc),
    ("red", "红色", 0xf28b82, 0xb3261e),
    ("yellow", "黄色", 0xfdd663, 0x805900),
    ("green", "绿色", 0x81c995, 0x137333),
    ("pink", "粉色", 0xf8a7cf, 0xaf236b),
    ("purple", "紫色", 0xc4a1fa, 0x7139b8),
    ("cyan", "青色", 0x71d7cb, 0x007369),
    ("orange", "橙色", 0xffb071, 0xae4d00),
];

pub fn blend(base: u32, tint: u32, amount: f64) -> u32 {
    let amount = if amount.is_nan() {
        0.0
    } else {
        amount.clamp(0.0, 1.0)
    };
    let channel = |shift: u32| {
        let a = ((base >> shift) & 255) as f64;
        let b = ((tint >> shift) & 255) as f64;
        ((a + (b - a) * amount).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn luma(rgb: u32) -> f64 {
    ((rgb >> 16) & 255) as f64 * 0.213
        + ((rgb >> 8) & 255) as f64 * 0.715
        + (rgb & 255) as f64 * 0.072
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Chrome {
    surface: Option<u32>,
    ink: Option<u32>,
    accent: Option<u32>,
    opaque: bool,
    contrast: Option<u8>,
    other_preset: bool,
}

impl Chrome {
    // The default desktop theme overrides the generic sidebar paint when
    // wallpaper tinting is enabled on macOS and Windows.
    const WINDOW_ALPHA: f64 = 0.80;
    const RAIL_ALPHA: f64 = 0.50;

    fn frame_color(&self, dark: bool, surface: u32, ink: u32) -> u32 {
        if dark {
            blend(surface, ink, 0.07)
        } else {
            let contrast = f64::from(self.contrast.unwrap_or(45));
            blend(surface, ink, 0.04 + (contrast - 45.) * 0.0012)
        }
    }

    // Opaque fallback for software previews and windows without a native material.
    fn docked_background(&self, dark: bool, surface: u32, ink: u32) -> u32 {
        if self.opaque || self.other_preset {
            return surface;
        }
        let frame = self.frame_color(dark, surface, ink);
        let base = if dark { 0x000000 } else { 0xf9f9f9 };
        let window = blend(base, frame, Self::WINDOW_ALPHA);
        blend(window, surface, Self::RAIL_ALPHA)
    }

    #[cfg(target_os = "macos")]
    fn material_tint(&self, dark: bool, surface: u32, ink: u32) -> Option<(u32, u8)> {
        if self.opaque || self.other_preset {
            return None;
        }
        // Composite the sidebar over the frame, keeping the remaining
        // transparency for the native material behind both layers.
        let frame = self.frame_color(dark, surface, ink);
        let frame_weight = (1.0 - Self::RAIL_ALPHA) * Self::WINDOW_ALPHA;
        let alpha = ((Self::RAIL_ALPHA + frame_weight) * 255.).round() as u32;
        let channel = |shift: u32| {
            let rail = f64::from((surface >> shift) & 255);
            let fill = f64::from((frame >> shift) & 255);
            let premul = (rail * Self::RAIL_ALPHA + fill * frame_weight).round() as u32;
            // Slint truncates channel * alpha / 255. Encode the smallest
            // input that preserves the rounded premultiplied value.
            (premul * 255).div_ceil(alpha) << shift
        };
        Some((channel(16) | channel(8) | channel(0), alpha as u8))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Theme {
    // Absent hints use the system appearance and the default 14 pt font.
    dark_mode: Option<bool>,
    font_size: Option<f64>,
    dark: Chrome,
    light: Chrome,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub bg: u32,
    #[cfg(target_os = "macos")]
    pub material_tint: Option<(u32, u8)>,
    pub ink: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub sub: u32,
    pub muted: u32,
    pub line: u32,
    pub field: u32,
    pub hover: u32,
    pub selected: u32,
    pub soft: u32,
}

struct CachedTheme {
    path: PathBuf,
    modified: SystemTime,
    bytes: u64,
    theme: Theme,
}

const MAX_BYTES: u64 = 8 * 1024 * 1024;
static CACHE: Mutex<Option<CachedTheme>> = Mutex::new(None);

impl Theme {
    pub fn read() -> Self {
        let home = env::var_os("CODEX_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
                env::var_os(key)
                    .filter(|s| !s.is_empty())
                    .map(|s| PathBuf::from(s).join(".codex"))
            });
        let Some(home) = home else {
            return Self::default();
        };
        let path = home.join("config.toml");
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let old = cache.as_ref().filter(|entry| entry.path == path);
        let previous = || old.map(|entry| entry.theme.clone()).unwrap_or_default();
        let Ok(info) = fs::metadata(&path) else {
            return previous();
        };
        if !info.is_file() || !(1..MAX_BYTES).contains(&info.len()) {
            return previous();
        }
        let Ok(modified) = info.modified() else {
            return previous();
        };
        if old.is_some_and(|c| c.modified == modified && c.bytes == info.len()) {
            return previous();
        }
        let Ok(file) = File::open(&path) else {
            return previous();
        };
        let Ok(theme) = Self::parse(BufReader::new((&file).take(MAX_BYTES))) else {
            return previous();
        };
        // The desktop can replace its settings while we are reading them.
        let Ok(after) = file.metadata() else {
            return previous();
        };
        if after.len() != info.len() || after.modified().ok() != Some(modified) {
            return previous();
        }
        *cache = Some(CachedTheme {
            path,
            modified,
            bytes: info.len(),
            theme: theme.clone(),
        });
        theme
    }

    // A bounded line reader for the plain scalar keys written by Codex Desktop.
    // Avoid retaining, deserializing or logging the rest of the configuration.
    pub(crate) fn parse(mut reader: impl BufRead) -> io::Result<Self> {
        let mut theme = Self::default();
        let mut section = String::new();
        let mut line = String::new();
        let mut multiline: Option<&str> = None;
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let raw = line.trim_start_matches('\u{feff}').trim();
            if let Some(end) = multiline {
                if raw.contains(end) {
                    multiline = None;
                }
                continue;
            }
            if raw.is_empty() || raw.starts_with('#') {
                continue;
            }
            if let Some(header) = raw.strip_prefix('[') {
                section = match header.split_once(']') {
                    Some((key, _)) if key.len() <= 256 => normalize_key(key) + ".",
                    _ => "-".to_owned(),
                };
                continue;
            }
            let Some((key, value)) = raw.split_once('=') else {
                continue;
            };
            let value = value.trim();
            if let Some(delimiter) = ["\"\"\"", "'''"]
                .into_iter()
                .find(|d| value.starts_with(*d))
            {
                if !value[3..].contains(delimiter) {
                    multiline = Some(delimiter);
                }
                continue;
            }
            if raw.len() > 256 || (!section.is_empty() && !section.starts_with("desktop.")) {
                continue;
            }
            let key = section.clone() + &normalize_key(key);
            if key == "desktop.sansfontsize" {
                let number = value.split('#').next().unwrap_or("").trim();
                if let Ok(size) = number.parse::<f64>() {
                    if size.is_finite() {
                        theme.font_size = Some(size.clamp(11.0, 22.0));
                    }
                }
                continue;
            }
            if key == "desktop.appearancetheme" {
                let Some(value) = quoted(value) else { continue };
                match value.to_ascii_lowercase().as_str() {
                    "light" => theme.dark_mode = Some(false),
                    "dark" => theme.dark_mode = Some(true),
                    "system" | "auto" => theme.dark_mode = None,
                    _ => {}
                }
                continue;
            }
            let Some((prefix, attr)) = key.rsplit_once('.') else {
                continue;
            };
            let chrome = match prefix {
                "desktop.appearancedarkchrometheme" => &mut theme.dark,
                "desktop.appearancelightchrometheme" => &mut theme.light,
                _ => continue,
            };
            let scalar = value.split('#').next().unwrap_or_default().trim();
            if attr == "opaquewindows" {
                if let Ok(opaque) = scalar.parse::<bool>() {
                    chrome.opaque = opaque;
                }
                continue;
            }
            if attr == "contrast" {
                if let Ok(contrast) = scalar.parse::<u8>() {
                    chrome.contrast = Some(contrast.min(100));
                }
                continue;
            }
            let Some(value) = quoted(value) else { continue };
            if attr == "presetid" {
                chrome.other_preset = !matches!(value, "codex" | "chatgpt" | "");
                continue;
            }
            let Some(hex) = value.strip_prefix('#') else {
                continue;
            };
            if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                continue;
            }
            let rgb = u32::from_str_radix(hex, 16).ok();
            match attr {
                "surface" | "background" => chrome.surface = rgb,
                "ink" => chrome.ink = rgb,
                "accent" => chrome.accent = rgb,
                _ => {}
            }
        }
        Ok(theme)
    }

    pub fn scale(&self) -> f64 {
        self.font_size.unwrap_or(14.0) / 14.0
    }

    pub fn palette(&self, system_dark: bool) -> Palette {
        self.window_palette(None, system_dark)
    }

    pub fn window_palette(&self, window_dark: Option<bool>, system_dark: bool) -> Palette {
        let dark = window_dark.or(self.dark_mode).unwrap_or(system_dark);
        let chrome = if dark { &self.dark } else { &self.light };
        let surface = chrome
            .surface
            .unwrap_or(if dark { 0x181818 } else { 0xffffff });
        let ink = chrome.ink.unwrap_or(if luma(surface) > 128. {
            0x1a1c1f
        } else {
            0xffffff
        });
        let bg = chrome.docked_background(dark, surface, ink);
        let accent = chrome.accent.unwrap_or(0x339cff);
        let tint = |amount| blend(bg, ink, amount);
        Palette {
            dark,
            bg,
            #[cfg(target_os = "macos")]
            material_tint: chrome.material_tint(dark, surface, ink),
            ink,
            accent,
            on_accent: if luma(accent) > 145. {
                0x101010
            } else {
                0xffffff
            },
            sub: tint(0.78),
            muted: tint(0.59),
            line: tint(0.095),
            field: tint(0.048),
            hover: tint(0.055),
            selected: tint(0.08),
            soft: tint(0.25),
        }
    }
}

fn normalize_key(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_whitespace() && !matches!(*c, '"' | '\''))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn quoted(raw: &str) -> Option<&str> {
    let ch = raw.chars().next().filter(|c| matches!(*c, '\'' | '"'))?;
    let (value, tail) = raw[1..].split_once(ch)?;
    let tail = tail.trim();
    (tail.is_empty() || tail.starts_with('#')).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_uses_system_and_native_dark_surface() {
        let theme = Theme::default();
        assert_eq!(theme.scale(), 1.0);
        assert!(!theme.palette(false).dark);
        assert_eq!(theme.palette(false).bg, 0xfbfbfb);
        let p = theme.palette(true);
        assert!(p.dark);
        assert_eq!(p.bg, 0x1c1c1c);
        assert_eq!(p.ink, 0xffffff);
        assert_eq!(p.accent, 0x339cff);
        assert_eq!(p.selected, blend(p.bg, p.ink, 0.08));
        assert_eq!(p.soft, blend(p.bg, p.ink, 0.25));
    }

    #[test]
    fn explicit_theme_overrides_system_and_respects_rgb() {
        let config = r##"
            [desktop]
            sansFontSize = 17.5 # points
            appearanceTheme = "dark"
            [desktop . "appearanceDarkChromeTheme"]
            opaqueWindows = true
            surface = '#203040'
            ink = "#F1eCAb" # hex
            [desktop.appearanceLightChromeTheme]
            ink = "#090909"
        "##;
        let theme = Theme::parse(config.as_bytes()).unwrap();
        assert_eq!(theme.scale(), 1.25);
        let p = theme.palette(false);
        assert!(p.dark);
        assert_eq!(p.bg, 0x203040);
        assert_eq!(p.ink, 0xf1ecab);
    }

    #[test]
    fn dotted_keys_font_limits_and_ink() {
        let config = b"desktop.sansFontSize=45\ndesktop.appearanceTheme='light'\n\
                       desktop.appearanceLightChromeTheme.ink='#232323'";
        let theme = Theme::parse(&config[..]).unwrap();
        assert_eq!(theme.scale(), 22.0 / 14.0);
        let p = theme.palette(true);
        assert!(!p.dark);
        assert_eq!(p.ink, 0x232323);
        let small = Theme::parse(&b"[desktop]\nsansFontSize=2"[..]).unwrap();
        assert_eq!(small.scale(), 11.0 / 14.0);
    }

    #[test]
    fn opaque_and_translucent_sidebars_have_separate_backgrounds() {
        let theme = |opaque: bool| {
            let config = format!(
                r##"
                [desktop]
                appearanceTheme = "dark"
                [desktop.appearanceDarkChromeTheme]
                surface = "#181818"
                ink = "#FFFFFF"
                opaqueWindows = {opaque} # desktop setting
            "##
            );
            Theme::parse(config.as_bytes()).unwrap().palette(false)
        };
        assert_eq!(theme(false).bg, 0x1c1c1c);
        assert_eq!(theme(true).bg, 0x181818);
        assert_eq!(theme(true).ink, theme(false).ink);
        let cfg = b"[desktop.appearanceDarkChromeTheme]\npresetId='other'\nsurface='#203040'";
        assert_eq!(Theme::parse(&cfg[..]).unwrap().palette(true).bg, 0x203040);
        let cfg = b"[desktop.appearanceLightChromeTheme]\ncontrast=95\nopaqueWindows=false";
        let light = Theme::parse(&cfg[..]).unwrap().palette(false);
        assert_ne!(light.bg, Theme::default().palette(false).bg);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn mac_sidebar_preserves_desktop_layer_weights_after_premultiplication() {
        let chrome = Chrome::default();
        for (surface, ink) in [
            (0x111111, 0xfcfcfc),
            (0x1b324f, 0xeaf4fc),
            (0xffffff, 0x111111),
            (0x000000, 0x000000),
            (0xffffff, 0xffffff),
        ] {
            for dark in [true, false] {
                let (rgb, alpha) = chrome.material_tint(dark, surface, ink).unwrap();
                assert_eq!(alpha, 230);
                let frame = chrome.frame_color(dark, surface, ink);
                for shift in [0, 8, 16] {
                    let channel = |color: u32| (color >> shift) & 255u32;
                    let expected = (5 * channel(surface) + 4 * channel(frame) + 5) / 10;
                    assert_eq!(channel(rgb) * u32::from(alpha) / 255, expected);
                }
            }
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn mac_material_tracks_theme_and_leaves_the_backdrop_visible() {
        let mut theme = Theme::default();
        let (default, alpha) = theme.palette(true).material_tint.unwrap();
        assert!((1..255).contains(&alpha));
        theme.dark.surface = Some(0x192c3f);
        let (custom, _) = theme.palette(true).material_tint.unwrap();
        assert_ne!(custom, default);
        assert_ne!(custom & 255, custom >> 16);
        theme.dark.opaque = true;
        assert_eq!(theme.palette(true).material_tint, None);
        theme.dark.opaque = false;
        theme.dark.other_preset = true;
        assert_eq!(theme.palette(true).material_tint, None);
        assert!(theme.palette(false).material_tint.is_some());
    }

    #[test]
    fn live_window_mode_overrides_stale_settings_and_can_change_both_ways() {
        let theme = Theme::parse(&b"[desktop]\nappearanceTheme='light'"[..]).unwrap();
        assert!(theme.window_palette(Some(true), false).dark);
        assert!(!theme.window_palette(Some(false), true).dark);
        assert!(!theme.window_palette(None, true).dark);
        assert!(Theme::default().window_palette(None, true).dark);
        assert!(!Theme::default().window_palette(None, false).dark);
    }

    #[test]
    fn system_mode_uses_independent_light_and_dark_colors() {
        let cfg = r##"
            [desktop]
            appearanceTheme = "system"
            [desktop.appearanceDarkChromeTheme]
            opaqueWindows = true
            accent = "#0169CC"
            ink = "#FCFCFC"
            surface = "#111111"
            [desktop.appearanceDarkChromeTheme.semanticColors]
            accent = "#AAAAAA"
            [desktop.appearanceLightChromeTheme]
            opaqueWindows = true
            surface = '#f4f7fb'
            ink = '#222629'
            accent = '#fac725'
        "##;
        let theme = Theme::parse(cfg.as_bytes()).unwrap();
        let d = theme.palette(true);
        let l = theme.palette(false);
        assert_eq!((d.bg, d.ink, d.accent), (0x111111, 0xfcfcfc, 0x0169cc));
        assert_eq!((l.bg, l.ink, l.accent), (0xf4f7fb, 0x222629, 0xfac725));
        assert_ne!(l.on_accent, d.on_accent);
    }

    #[test]
    fn unrelated_sections_and_malformed_values_are_ignored() {
        let config = r##"
            notes = """
            [desktop]
            appearanceTheme = "dark"
            """
            [desktop]
            sansFontSize = NaN
            appearanceTheme = 'dark' extra
            appearanceLightChromeTheme.surface = "#123"
            [different]
            sansFontSize = 20
            desktop.appearanceTheme = 'dark'
        "##;
        assert_eq!(Theme::parse(config.as_bytes()).unwrap(), Theme::default());
    }

    #[test]
    fn rgb_rounding_and_swatch_order() {
        assert_eq!(blend(0, 0xffffff, 0.5), 0x808080);
        assert_eq!(blend(0x123456, 0xffffff, -0.5), 0x123456);
        assert_eq!(blend(0x123456, 0xffffff, 1.1), 0xffffff);
        assert_eq!(SWATCHES[0].0, "gray");
        assert_eq!(SWATCHES[8], ("orange", "橙色", 0xffb071, 0xae4d00));
    }
}
