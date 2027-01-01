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

// Use only the client's known standalone command. Never replay arbitrary
// keys from a custom keymap or invoke a reassigned shortcut.
pub fn check_standalone_binding() -> Result<(), &'static str> {
    const UNAVAILABLE: &str = "无法确认独立会话的按键设置。请在原生窗口中选择「新建独立会话」。";
    let path = crate::catalog::home()
        .ok_or(UNAVAILABLE)?
        .join("keybindings.json");
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(text) if standalone_binding_available(&text, cfg!(target_os = "macos")) => Ok(()),
        _ => Err(UNAVAILABLE),
    }
}

fn standalone_binding_available(text: &str, mac: bool) -> bool {
    if text.trim().is_empty() {
        return true;
    }
    #[derive(serde::Deserialize)]
    struct Binding {
        command: String,
        key: Option<String>,
    }
    let Ok(bindings) = serde_json::from_str::<Vec<Binding>>(text) else {
        return false;
    };
    bindings.iter().all(|b| {
        let native = b.command == "newProjectlessTask";
        let Some(key) = &b.key else { return !native };
        let lower = key.to_ascii_lowercase();
        let mut chords = lower.split_whitespace();
        let mut mods = chords
            .next()
            .unwrap_or_default()
            .split('+')
            .map(|part| match part {
                "cmdorctrl" | "commandorcontrol" => "primary",
                "cmd" | "command" | "meta" | "super" if mac => "primary",
                "ctrl" | "control" if !mac => "primary",
                "option" => "alt",
                other => other,
            })
            .collect::<Vec<_>>();
        mods.sort_unstable();
        let default = mods == ["alt", "o", "primary"];
        if native {
            default && chords.next().is_none()
        } else {
            !default
        }
    })
}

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
        // Windows may have an invite row below the account row. Keep both
        // clear until UIA has measured the actual footer.
        let footer = if cfg!(windows) {
            ((46. + 48.) * scale.max(1.) * d).ceil() as u32
        } else {
            (46. * scale * d).round() as u32
        };
        let fallback_bottom = self.height.saturating_sub(footer);
        let frame = if let Some(bounds) = self.viewport {
            bounds
        } else {
            let available = (self.width as f64 / d - 180.).max(0.);
            let estimate = (self.width as f64 / d * 0.3).clamp(312. * scale, 440. * scale);
            let w = width
                .filter(|v| (160.0..=1600.0).contains(v))
                .unwrap_or(estimate)
                .min(available);
            let top = self.titlebar + (if cfg!(windows) { 118. } else { 98. }) * scale;
            let t = (top * d).round() as u32;
            Viewport {
                x: self.x,
                y: self.y + t as i32,
                width: (w * d).floor() as u32,
                height: fallback_bottom.saturating_sub(t),
            }
        };
        let min_h = if self.viewport.is_some() { 128. } else { 240. };
        if collapsed || f64::from(frame.width) < 210. * d || f64::from(frame.height) < min_h * d {
            let h = (58. * d).round() as u32;
            // Leave about two rows below the tab in Recents. Reduce the
            // gap in short windows so the tab stays in the lower quarter.
            // Windows reports a tab-sized placeholder for a hidden sidebar.
            let (bottom, space) = if frame.height > h {
                let top = frame.y.saturating_sub(self.y).max(0) as u32;
                let height = frame.height.min(self.height.saturating_sub(top));
                (top.min(self.height) + height, height)
            } else {
                (fallback_bottom, fallback_bottom)
            };
            let gap = ((64. * d).round() as u32).min(space.saturating_sub(h) / 4);
            let offset = bottom.saturating_sub(h + gap);
            return (
                Viewport {
                    x: self.x,
                    y: self.y + offset as i32,
                    width: (38. * d).round() as u32,
                    height: h,
                },
                true,
            );
        }
        // The Windows client paints its separator inside the last logical
        // pixel of the sidebar. Apply the inset once to either layout source.
        #[cfg(windows)]
        let frame = Viewport {
            width: frame.width.saturating_sub(d.ceil() as u32),
            ..frame
        };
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
    fn standalone_command_does_not_trigger_a_reassigned_binding() {
        for mac in [false, true] {
            assert!(standalone_binding_available("[]", mac));
            assert!(standalone_binding_available(
                r#"[{"command":"newProjectlessTask","key":"CmdOrCtrl+Alt+O"}]"#,
                mac
            ));
            assert!(standalone_binding_available(
                r#"[{"command":"newThread","key":"CmdOrCtrl+N"}]"#,
                mac
            ));
            for blocked in [
                r#"[{"command":"newProjectlessTask","key":null}]"#,
                r#"[{"command":"newProjectlessTask","key":"Alt+T"}]"#,
                r#"[{"command":"another","key":"Alt+CmdOrCtrl+O"}]"#,
                "{invalid",
            ] {
                assert!(!standalone_binding_available(blocked, mac));
            }
        }
        assert!(!standalone_binding_available(
            r#"[{"command":"other","key":"Control+Alt+o"}]"#,
            false
        ));
        assert!(!standalone_binding_available(
            r#"[{"command":"other","key":"Option+Command+O"}]"#,
            true
        ));
    }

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
        for (width, expected) in [(Some(390.), 390), (None, 432)] {
            let (rect, compact) = host.layout(false, width, 1.);
            assert!(!compact);
            assert_eq!(rect.width, expected - u32::from(cfg!(windows)));
        }
    }

    #[test]
    #[cfg(windows)]
    fn windows_fallback_clears_both_native_footer_rows_at_fractional_dpi() {
        for dpi in [1., 1.25, 1.5, 1.75, 2.] {
            let host = Host {
                x: -2560,
                y: -180,
                width: 2560,
                height: 1390,
                dpi,
                viewport: None,
                titlebar: 32.,
            };
            for scale in [0.8, 1., 1.25] {
                let (rect, compact) = host.layout(false, Some(447.), scale);
                assert!(!compact);
                let bottom = rect.y + rect.height as i32;
                assert!(bottom <= host.y + 1390 - (94. * dpi * scale.max(1.)).ceil() as i32);
                if dpi == 1.25 && scale == 1. {
                    assert_eq!(bottom - host.y, 1272);
                    assert_eq!(rect.height, 1084);
                }
            }
        }
    }

    #[test]
    #[cfg(windows)]
    fn windows_preserves_the_right_separator_without_moving_the_left_edge() {
        for dpi in [1.0_f64, 1.25, 1.5, 1.75, 2.0] {
            let mut host = Host {
                x: -2560,
                y: 0,
                width: 2560,
                height: 1390,
                dpi,
                viewport: None,
                titlebar: 32.,
            };
            let (fallback, _) = host.layout(false, Some(447.), 1.);
            assert_eq!(fallback.x, host.x);
            assert_eq!(
                fallback.width + dpi.ceil() as u32,
                (447. * dpi).floor() as u32
            );
            let measured = Viewport {
                x: -2560,
                y: 188,
                width: 559,
                height: 1084,
            };
            host.viewport = Some(measured);
            let (actual, compact) = host.layout(false, None, 1.);
            assert!(!compact);
            assert_eq!(
                actual,
                Viewport {
                    width: 559 - dpi.ceil() as u32,
                    ..measured
                }
            );
            assert_eq!(
                host.layout(true, None, 1.).0.width,
                (38. * dpi).round() as u32
            );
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
        assert_eq!(full.width, if cfg!(windows) { 548 } else { 550 });
        let (tab, mini) = host.layout(true, None, 1.);
        assert!(mini);
        assert_eq!((tab.x, tab.width, tab.height), (-1800, 48, 73));
        assert_eq!(tab.y + tab.height as i32 + 80, full.y + full.height as i32);
        let measured = Viewport {
            x: -1800,
            y: 186,
            width: 315,
            height: 525,
        };
        host.viewport = Some(measured);
        let visible = Viewport {
            width: if cfg!(windows) { 313 } else { 315 },
            ..measured
        };
        assert_eq!(host.layout(false, Some(440.), 1.), (visible, false));
        assert!(columns(315. / 1.25, 1., 0., 0.).0);
        host.viewport = None;
        assert!(host.layout(false, Some(201.), 1.).1);
        assert!(!host.layout(false, Some(440.), 1.).1);
    }

    #[test]
    fn collapsed_tab_leaves_two_rows_above_the_footer_and_follows_the_window() {
        for dpi in [1., 1.25, 1.5, 1.75, 2.] {
            let mut host = Host {
                x: -2560,
                y: -195,
                width: 2560,
                height: 1390,
                dpi,
                viewport: Some(Viewport {
                    x: -2560,
                    y: -7,
                    width: 559,
                    height: 1084,
                }),
                titlebar: 32.,
            };
            let (tab, compact) = host.layout(true, None, 1.);
            assert!(compact);
            assert_eq!(tab.x, host.x);
            assert_eq!(tab.y + tab.height as i32, 1077 - (64. * dpi).round() as i32);
            if dpi == 1.25 {
                assert_eq!(tab.y + tab.height as i32 / 2, 960);
            }
            host.viewport = None;
            let fallback = host.layout(true, None, 1.).0;
            host.viewport = Some(Viewport { y: host.y, ..tab });
            assert_eq!(host.layout(false, None, 1.), (fallback, true));
        }
    }

    #[test]
    fn short_sidebars_keep_the_tab_inside_the_scroll_area() {
        let mut host = Host {
            x: 300,
            y: 60,
            width: 600,
            height: 400,
            dpi: 1.,
            viewport: None,
            titlebar: 32.,
        };
        for height in [65, 100, 160, 210] {
            host.viewport = Some(Viewport {
                x: host.x,
                y: 170,
                width: 190,
                height,
            });
            let (tab, compact) = host.layout(false, None, 1.);
            assert!(compact);
            assert!(tab.y >= 170 + (height as i32 - tab.height as i32) * 3 / 4);
            assert!(tab.y + tab.height as i32 <= 170 + height as i32);
        }
    }
}
