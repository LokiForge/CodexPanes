#[cfg(target_os = "windows")]
pub mod startup;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::Native;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{old_preferences, Native};

#[cfg(not(any(
    target_os = "windows",
    all(target_os = "macos", target_arch = "aarch64")
)))]
compile_error!("Codex Panes supports Windows and Apple Silicon macOS.");

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct Host {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub dpi: f64,
    pub viewport: Option<Viewport>,
    pub titlebar: f64,
}

impl Host {
    pub fn layout(&self, collapsed: bool, width: Option<f64>, scale: f64) -> (Viewport, bool) {
        let d = self.dpi;
        let frame = if let Some(bounds) = self.viewport {
            bounds
        } else {
            let available = (self.width as f64 / d - 180.).max(0.);
            let estimate = (self.width as f64 / d * 0.3).clamp(312. * scale, 440. * scale);
            let w = width
                .filter(|v| (160.0..=1600.0).contains(v))
                .unwrap_or(estimate)
                .min(available);
            // The two window managers reserve different heights for native controls.
            let (top, bottom) = if cfg!(windows) {
                (self.titlebar + 118. * scale, (72. * scale).max(70.))
            } else {
                (self.titlebar + 98. * scale, 46. * scale)
            };
            let t = (top * d).round() as u32;
            Viewport {
                x: self.x,
                y: self.y + t as i32,
                width: (w * d).floor() as u32,
                height: self.height.saturating_sub(t + (bottom * d).round() as u32),
            }
        };
        let min_h = if self.viewport.is_some() { 128. } else { 240. };
        if collapsed || f64::from(frame.width) < 210. * d || f64::from(frame.height) < min_h * d {
            let h = (58. * d).round() as u32;
            return (
                Viewport {
                    x: self.x,
                    y: self.y + self.height.saturating_sub(h) as i32 / 2,
                    width: (38. * d).round() as u32,
                    height: h,
                },
                true,
            );
        }
        (frame, false)
    }
}

pub fn columns(width: f64, scale: f64, ratio: f64, drag: f64) -> (bool, f64) {
    let min = 118. * scale;
    let max = (480. * scale).min(width - 209. * scale);
    if max < min {
        return (true, 0.);
    }
    let base = if ratio > 0. {
        width * ratio
    } else {
        (width * 0.385).min(230. * scale)
    };
    (false, (base.round() + drag).clamp(min, max))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mac_layout_cases() {
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../shared/layout-cases.json")).unwrap();
        assert!(cases.len() >= 19);
        for item in cases {
            let n = |k: &str| item[k].as_f64().unwrap();
            let (narrow, project) = columns(n("width"), n("scale"), n("ratio"), n("drag"));
            assert_eq!(narrow, item["narrow"].as_bool().unwrap());
            assert!((project - n("projectWidth")).abs() < 0.01, "{item}");
        }
    }
    #[test]
    fn unmeasured_sidebar_works_with_or_without_saved_width() {
        let host = Host {
            x: 0,
            y: 0,
            width: 1440,
            height: 900,
            dpi: 1.,
            viewport: None,
            titlebar: 32.,
        };
        for (width, expected, description) in [
            (Some(390.), 390, "已按 ChatGPT 保存的侧栏宽度自动调整"),
            (None, 432, "已按窗口大小和字号自动调整"),
        ] {
            let (rect, compact) = host.layout(false, width, 1.);
            assert!(!compact);
            assert_eq!(rect.width, expected);
            assert_eq!(crate::layout_label(&host, width.is_some()), description);
        }
    }

    #[test]
    fn geometry() {
        let mut host = Host {
            x: -1800,
            y: 16,
            width: 1800,
            height: 1000,
            dpi: 1.25,
            viewport: None,
            titlebar: 32.,
        };
        let (full, mini) = host.layout(false, Some(440.), 1.);
        assert!(!mini);
        assert_eq!(full.width, 550);
        let (tab, mini) = host.layout(true, None, 1.);
        assert!(mini);
        assert_eq!((tab.x, tab.width, tab.height), (-1800, 48, 73));
        assert!((tab.y + tab.height as i32 / 2 - 516).abs() <= 1);
        let measured = Viewport {
            x: -1800,
            y: 186,
            width: 315,
            height: 525,
        };
        host.viewport = Some(measured);
        assert_eq!(host.layout(false, Some(440.), 1.), (measured, false));
        assert!(columns(315. / 1.25, 1., 0., 0.).0);
        host.viewport = None;
        assert!(host.layout(false, Some(201.), 1.).1);
        assert!(!host.layout(false, Some(440.), 1.).1);
    }
}
