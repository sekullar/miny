//! Pure window-placement validation against available monitor work areas, plus
//! Win32 / winit monitor enumeration helpers.

use ade_state::WindowPlacement;
use winit::event_loop::ActiveEventLoop;

pub const DEFAULT_WINDOW_LOGICAL_WIDTH: u32 = 1280;
pub const DEFAULT_WINDOW_LOGICAL_HEIGHT: u32 = 800;
pub const MIN_WINDOW_LOGICAL_WIDTH: u32 = 320;
pub const MIN_WINDOW_LOGICAL_HEIGHT: u32 = 240;

/// Logical height of Miny's top title/drag strip used to judge whether a restored
/// window is reachable on a connected display.
pub const TITLEBAR_LOGICAL_HEIGHT: f64 = 40.0;
/// Minimum visible titlebar width (logical px) required for a restored window to be
/// accepted on a monitor rather than falling back to the primary display.
pub const MIN_VISIBLE_TITLEBAR_LOGICAL_WIDTH: f64 = 120.0;
/// Minimum visible titlebar height (logical px) required for a restored window to be
/// accepted on a monitor rather than falling back to the primary display.
pub const MIN_VISIBLE_TITLEBAR_LOGICAL_HEIGHT: f64 = 24.0;

/// Physical-pixel work area and DPI scale factor for one connected monitor.
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorWorkArea {
    pub name: Option<String>,
    /// Physical-pixel X origin of the monitor's usable work area (excluding taskbar).
    pub x: i32,
    /// Physical-pixel Y origin of the monitor's usable work area (excluding taskbar).
    pub y: i32,
    /// Physical-pixel width of the monitor's usable work area.
    pub width: u32,
    /// Physical-pixel height of the monitor's usable work area.
    pub height: u32,
    /// Monitor DPI scale factor (e.g. `1.0`, `1.25`, `1.5`, `2.0`).
    pub scale_factor: f64,
    pub is_primary: bool,
}

impl MonitorWorkArea {
    fn is_valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self.scale_factor.is_finite()
            && self.scale_factor > 0.0
    }

    fn effective_scale(&self) -> f64 {
        self.scale_factor.clamp(0.5, 8.0)
    }

    fn logical_work_size(&self) -> (u32, u32) {
        let scale = self.effective_scale();
        let w = (f64::from(self.width) / scale).floor().max(1.0) as u32;
        let h = (f64::from(self.height) / scale).floor().max(1.0) as u32;
        (w, h)
    }
}

/// Validated startup geometry ready to apply to a winit `Window`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedWindowPlacement {
    /// Physical outer position, or `None` when no monitor geometry is available.
    pub position: Option<(i32, i32)>,
    /// Logical inner width clamped to the target monitor's usable work area.
    pub logical_width: u32,
    /// Logical inner height clamped to the target monitor's usable work area.
    pub logical_height: u32,
    pub maximized: bool,
    /// `true` when the saved rectangle did not sufficiently intersect any connected
    /// monitor and was moved back to the primary/default display.
    pub fell_back_to_primary: bool,
}

fn fit_logical_size_to_monitor(saved: &WindowPlacement, monitor: &MonitorWorkArea) -> (u32, u32) {
    let (work_w, work_h) = monitor.logical_work_size();
    let min_w = MIN_WINDOW_LOGICAL_WIDTH.min(work_w);
    let min_h = MIN_WINDOW_LOGICAL_HEIGHT.min(work_h);
    let logical_w = saved.width.clamp(min_w, work_w);
    let logical_h = saved.height.clamp(min_h, work_h);
    (logical_w, logical_h)
}

fn physical_dims_for_monitor(
    logical_w: u32,
    logical_h: u32,
    monitor: &MonitorWorkArea,
) -> (i64, i64) {
    let scale = monitor.effective_scale();
    let phys_w = (f64::from(logical_w) * scale)
        .round()
        .clamp(1.0, f64::from(monitor.width)) as i64;
    let phys_h = (f64::from(logical_h) * scale)
        .round()
        .clamp(1.0, f64::from(monitor.height)) as i64;
    (phys_w, phys_h)
}

fn titlebar_intersection_logical_area(
    saved: &WindowPlacement,
    monitor: &MonitorWorkArea,
) -> Option<u64> {
    let scale = monitor.effective_scale();
    let (logical_w, logical_h) = fit_logical_size_to_monitor(saved, monitor);
    let (phys_w, phys_h) = physical_dims_for_monitor(logical_w, logical_h, monitor);
    let title_h_phys = ((TITLEBAR_LOGICAL_HEIGHT * scale).round() as i64).clamp(1, phys_h);

    let tx0 = i64::from(saved.x);
    let ty0 = i64::from(saved.y);
    let tx1 = tx0.saturating_add(phys_w);
    let ty1 = ty0.saturating_add(title_h_phys);

    let mx0 = i64::from(monitor.x);
    let my0 = i64::from(monitor.y);
    let mx1 = mx0.saturating_add(i64::from(monitor.width));
    let my1 = my0.saturating_add(i64::from(monitor.height));

    let ix = (tx1.min(mx1) - tx0.max(mx0)).max(0);
    let iy = (ty1.min(my1) - ty0.max(my0)).max(0);

    let req_w = ((MIN_VISIBLE_TITLEBAR_LOGICAL_WIDTH * scale).round() as i64)
        .min(phys_w)
        .max(1);
    let req_h = ((MIN_VISIBLE_TITLEBAR_LOGICAL_HEIGHT * scale).round() as i64)
        .min(title_h_phys)
        .max(1);

    if ix >= req_w && iy >= req_h {
        // Normalize overlap to logical px^2 so higher-DPI neighbors do not dominate by scale^2.
        let logical_w_overlap = ix as f64 / scale;
        let logical_h_overlap = iy as f64 / scale;
        Some((logical_w_overlap * logical_h_overlap).round().max(1.0) as u64)
    } else {
        None
    }
}

fn clamp_i64_to_i32(v: i64) -> i32 {
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

fn center_on_monitor(
    saved: &WindowPlacement,
    monitor: &MonitorWorkArea,
) -> ResolvedWindowPlacement {
    let (logical_width, logical_height) = fit_logical_size_to_monitor(saved, monitor);
    let (phys_w, phys_h) = physical_dims_for_monitor(logical_width, logical_height, monitor);
    let mx0 = i64::from(monitor.x);
    let my0 = i64::from(monitor.y);
    let x = mx0.saturating_add((i64::from(monitor.width) - phys_w).max(0) / 2);
    let y = my0.saturating_add((i64::from(monitor.height) - phys_h).max(0) / 2);
    ResolvedWindowPlacement {
        position: Some((clamp_i64_to_i32(x), clamp_i64_to_i32(y))),
        logical_width,
        logical_height,
        maximized: saved.maximized,
        fell_back_to_primary: true,
    }
}

/// Validate a persisted `WindowPlacement` against currently connected monitor work areas.
///
/// Rules:
/// - If a monitor's usable work area intersects at least a reachable strip of the saved
///   titlebar (`>= 120x24` logical px scaled by that monitor's DPI), the window is restored
///   onto the best matching monitor (largest intersection area, breaking ties by saved
///   monitor name then primary flag).
/// - Window width/height are always clamped into the target monitor's logical work area.
/// - If the saved window is oversized for the target monitor (or maximized), its origin is
///   clamped cleanly inside the target monitor's work area; otherwise `y` is kept reachable
///   within the monitor work area so the titlebar cannot sit above the top edge.
/// - If no connected monitor meaningfully intersects the saved titlebar (e.g., an external
///   monitor was disconnected, coordinates were off-screen, or Windows minimized-window
///   coordinates `-32000,-32000` were persisted), the window falls back to the primary
///   monitor centered within its work area.
pub fn resolve_window_placement(
    saved: &WindowPlacement,
    monitors: &[MonitorWorkArea],
) -> ResolvedWindowPlacement {
    let valid_monitors: Vec<&MonitorWorkArea> = monitors.iter().filter(|m| m.is_valid()).collect();
    if valid_monitors.is_empty() {
        return ResolvedWindowPlacement {
            position: None,
            logical_width: saved
                .width
                .clamp(MIN_WINDOW_LOGICAL_WIDTH, DEFAULT_WINDOW_LOGICAL_WIDTH),
            logical_height: saved
                .height
                .clamp(MIN_WINDOW_LOGICAL_HEIGHT, DEFAULT_WINDOW_LOGICAL_HEIGHT),
            maximized: saved.maximized,
            fell_back_to_primary: true,
        };
    }

    let primary = valid_monitors
        .iter()
        .copied()
        .find(|m| m.is_primary)
        .unwrap_or(valid_monitors[0]);

    let mut best: Option<(&MonitorWorkArea, u64, bool)> = None;
    for &monitor in &valid_monitors {
        let Some(area) = titlebar_intersection_logical_area(saved, monitor) else {
            continue;
        };
        let name_matches = saved.monitor.as_deref().is_some_and(|saved_name| {
            monitor
                .name
                .as_deref()
                .is_some_and(|m_name| m_name.eq_ignore_ascii_case(saved_name))
        });
        let better = match best {
            None => true,
            Some((prev_m, prev_area, prev_name_match)) => {
                (area, name_matches, monitor.is_primary)
                    > (prev_area, prev_name_match, prev_m.is_primary)
            }
        };
        if better {
            best = Some((monitor, area, name_matches));
        }
    }

    let Some((target, _, _)) = best else {
        return center_on_monitor(saved, primary);
    };

    let (logical_width, logical_height) = fit_logical_size_to_monitor(saved, target);
    let (phys_w, phys_h) = physical_dims_for_monitor(logical_width, logical_height, target);
    let scale = target.effective_scale();
    let title_h_phys = ((TITLEBAR_LOGICAL_HEIGHT * scale).round() as i64).clamp(1, phys_h);

    let mx0 = i64::from(target.x);
    let my0 = i64::from(target.y);
    let mx1 = mx0.saturating_add(i64::from(target.width));
    let my1 = my0.saturating_add(i64::from(target.height));

    let width_clamped = logical_width < saved.width;
    let height_clamped = logical_height < saved.height;

    let x = if saved.maximized || width_clamped {
        i64::from(saved.x).clamp(mx0, (mx1 - phys_w).max(mx0))
    } else {
        let req_w = ((MIN_VISIBLE_TITLEBAR_LOGICAL_WIDTH * scale).round() as i64)
            .min(phys_w)
            .max(1);
        i64::from(saved.x).clamp(mx0 - phys_w + req_w, mx1 - req_w)
    };

    let y = if saved.maximized || height_clamped {
        i64::from(saved.y).clamp(my0, (my1 - phys_h).max(my0))
    } else {
        i64::from(saved.y).clamp(my0, (my1 - title_h_phys).max(my0))
    };

    ResolvedWindowPlacement {
        position: Some((clamp_i64_to_i32(x), clamp_i64_to_i32(y))),
        logical_width,
        logical_height,
        maximized: saved.maximized,
        fell_back_to_primary: false,
    }
}

struct WinitMonitorEntry {
    name: Option<String>,
    pos: (i32, i32),
    size: (u32, u32),
    scale_factor: f64,
    is_primary: bool,
}

/// Collect connected monitor work areas and DPI scale factors from the OS / winit event loop.
pub fn collect_monitor_work_areas(el: &ActiveEventLoop) -> Vec<MonitorWorkArea> {
    let primary_name = el.primary_monitor().and_then(|m| m.name());
    let primary_pos = el
        .primary_monitor()
        .map(|m| (m.position().x, m.position().y));
    let winit_monitors: Vec<WinitMonitorEntry> = el
        .available_monitors()
        .map(|m| {
            let name = m.name();
            let pos = (m.position().x, m.position().y);
            let size = (m.size().width, m.size().height);
            let is_primary = primary_name
                .as_deref()
                .zip(name.as_deref())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                || primary_pos == Some(pos);
            WinitMonitorEntry {
                name,
                pos,
                size,
                scale_factor: m.scale_factor(),
                is_primary,
            }
        })
        .collect();

    #[cfg(windows)]
    {
        let win_monitors = win32_enum_monitor_work_areas();
        if !win_monitors.is_empty() {
            return win_monitors
                .into_iter()
                .map(|wm| {
                    let scale_factor = winit_monitors
                        .iter()
                        .find(|entry| {
                            entry
                                .name
                                .as_deref()
                                .zip(wm.name.as_deref())
                                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                                || entry.pos == (wm.monitor_x, wm.monitor_y)
                        })
                        .map_or(1.0, |entry| entry.scale_factor);
                    MonitorWorkArea {
                        name: wm.name,
                        x: wm.work_x,
                        y: wm.work_y,
                        width: wm.work_width,
                        height: wm.work_height,
                        scale_factor,
                        is_primary: wm.is_primary,
                    }
                })
                .collect();
        }
    }

    winit_monitors
        .into_iter()
        .map(|entry| MonitorWorkArea {
            name: entry.name,
            x: entry.pos.0,
            y: entry.pos.1,
            width: entry.size.0,
            height: entry.size.1,
            scale_factor: entry.scale_factor,
            is_primary: entry.is_primary,
        })
        .collect()
}

#[cfg(windows)]
struct Win32MonitorEntry {
    name: Option<String>,
    monitor_x: i32,
    monitor_y: i32,
    work_x: i32,
    work_y: i32,
    work_width: u32,
    work_height: u32,
    is_primary: bool,
}

#[cfg(windows)]
fn win32_enum_monitor_work_areas() -> Vec<Win32MonitorEntry> {
    use std::{ffi::c_void, mem, ptr};

    const MONITORINFOF_PRIMARY: u32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct WinRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct MonitorInfoExW {
        cb_size: u32,
        rc_monitor: WinRect,
        rc_work: WinRect,
        dw_flags: u32,
        sz_device: [u16; 32],
    }

    type MonitorEnumProc =
        unsafe extern "system" fn(*mut c_void, *mut c_void, *mut WinRect, isize) -> i32;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumDisplayMonitors(
            hdc: *mut c_void,
            clip: *const WinRect,
            callback: MonitorEnumProc,
            data: isize,
        ) -> i32;
        fn GetMonitorInfoW(hmonitor: *mut c_void, info: *mut MonitorInfoExW) -> i32;
    }

    unsafe extern "system" fn enum_cb(
        hmonitor: *mut c_void,
        _hdc: *mut c_void,
        _rect: *mut WinRect,
        data: isize,
    ) -> i32 {
        let out = unsafe { &mut *(data as *mut Vec<Win32MonitorEntry>) };
        let mut info = MonitorInfoExW {
            cb_size: mem::size_of::<MonitorInfoExW>() as u32,
            rc_monitor: WinRect::default(),
            rc_work: WinRect::default(),
            dw_flags: 0,
            sz_device: [0; 32],
        };
        if unsafe { GetMonitorInfoW(hmonitor, &mut info) } != 0 {
            let work_w = info.rc_work.right.saturating_sub(info.rc_work.left);
            let work_h = info.rc_work.bottom.saturating_sub(info.rc_work.top);
            if work_w > 0 && work_h > 0 {
                let nul = info
                    .sz_device
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(info.sz_device.len());
                let name = String::from_utf16(&info.sz_device[..nul])
                    .ok()
                    .filter(|s| !s.is_empty());
                out.push(Win32MonitorEntry {
                    name,
                    monitor_x: info.rc_monitor.left,
                    monitor_y: info.rc_monitor.top,
                    work_x: info.rc_work.left,
                    work_y: info.rc_work.top,
                    work_width: work_w as u32,
                    work_height: work_h as u32,
                    is_primary: (info.dw_flags & MONITORINFOF_PRIMARY) != 0,
                });
            }
        }
        1
    }

    let mut entries: Vec<Win32MonitorEntry> = Vec::new();
    let ptr_data = (&mut entries as *mut Vec<Win32MonitorEntry>) as isize;
    let _ = unsafe { EnumDisplayMonitors(ptr::null_mut(), ptr::null(), enum_cb, ptr_data) };
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary_1080p() -> MonitorWorkArea {
        MonitorWorkArea {
            name: Some(r"\\.\DISPLAY1".into()),
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
            scale_factor: 1.0,
            is_primary: true,
        }
    }

    #[test]
    fn disconnected_monitor_falls_back_to_primary_centered() {
        let monitors = [primary_1080p()];
        let saved = WindowPlacement {
            x: 2150,
            y: 120,
            width: 1280,
            height: 800,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY2".into()),
        };

        let resolved = resolve_window_placement(&saved, &monitors);
        assert!(resolved.fell_back_to_primary);
        assert_eq!(resolved.logical_width, 1280);
        assert_eq!(resolved.logical_height, 800);
        // Centered on 1920x1040 work area: (320, 120).
        assert_eq!(resolved.position, Some((320, 120)));

        // Minimized Windows coordinates (-32000, -32000) and extreme values also fall back safely.
        for bad_pos in [
            (-32_000, -32_000),
            (i32::MIN, i32::MIN),
            (i32::MAX, i32::MAX),
        ] {
            let extreme = WindowPlacement {
                x: bad_pos.0,
                y: bad_pos.1,
                ..saved.clone()
            };
            let res = resolve_window_placement(&extreme, &monitors);
            assert!(
                res.fell_back_to_primary,
                "expected fallback for {bad_pos:?}"
            );
            assert_eq!(res.position, Some((320, 120)));
        }
    }

    #[test]
    fn partially_outside_window_keeps_reachable_and_rescues_unreachable() {
        let monitors = [primary_1080p()];

        // 1. Partially off the right edge, but 420px of titlebar still visible -> keep on monitor.
        let reachable = WindowPlacement {
            x: 1500,
            y: 80,
            width: 1280,
            height: 800,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY1".into()),
        };
        let res_ok = resolve_window_placement(&reachable, &monitors);
        assert!(!res_ok.fell_back_to_primary);
        assert_eq!(res_ok.position, Some((1500, 80)));

        // 2. Slightly above top edge (y = -10: 30px of 40px titlebar visible >= 24px) -> stays on
        //    monitor, clamped down to y = 0 so the full titlebar is draggable.
        let top_clipped = WindowPlacement {
            x: 200,
            y: -10,
            width: 1280,
            height: 800,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY1".into()),
        };
        let res_top = resolve_window_placement(&top_clipped, &monitors);
        assert!(!res_top.fell_back_to_primary);
        assert_eq!(res_top.position, Some((200, 0)));

        // 3. Barely touching right edge (only 40px of titlebar visible < 120px) -> fallback!
        let barely_right = WindowPlacement {
            x: 1880,
            y: 100,
            width: 1280,
            height: 800,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY1".into()),
        };
        let res_right = resolve_window_placement(&barely_right, &monitors);
        assert!(res_right.fell_back_to_primary);
        assert_eq!(res_right.position, Some((320, 120)));

        // 4. Titlebar mostly above top edge (only 10px of 40px visible < 24px) -> fallback!
        let barely_top = WindowPlacement {
            x: 200,
            y: -30,
            width: 1280,
            height: 800,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY1".into()),
        };
        let res_barely_top = resolve_window_placement(&barely_top, &monitors);
        assert!(res_barely_top.fell_back_to_primary);
        assert_eq!(res_barely_top.position, Some((320, 120)));

        // 5. Titlebar pushed below bottom taskbar edge (only 10px visible < 24px) -> fallback!
        let barely_bottom = WindowPlacement {
            x: 200,
            y: 1030,
            width: 1280,
            height: 800,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY1".into()),
        };
        let res_bottom = resolve_window_placement(&barely_bottom, &monitors);
        assert!(res_bottom.fell_back_to_primary);
        assert_eq!(res_bottom.position, Some((320, 120)));
    }

    #[test]
    fn valid_negative_coordinates_on_multi_monitor_setup_are_preserved() {
        let left_monitor = MonitorWorkArea {
            name: Some(r"\\.\DISPLAY2".into()),
            x: -1920,
            y: 0,
            width: 1920,
            height: 1040,
            scale_factor: 1.0,
            is_primary: false,
        };
        let top_monitor = MonitorWorkArea {
            name: Some(r"\\.\DISPLAY3".into()),
            x: 0,
            y: -1080,
            width: 1920,
            height: 1040,
            scale_factor: 1.0,
            is_primary: false,
        };
        let monitors = [primary_1080p(), left_monitor, top_monitor];

        let on_left = WindowPlacement {
            x: -1700,
            y: 90,
            width: 1280,
            height: 800,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY2".into()),
        };
        let res_left = resolve_window_placement(&on_left, &monitors);
        assert!(!res_left.fell_back_to_primary);
        assert_eq!(res_left.position, Some((-1700, 90)));
        assert_eq!(res_left.logical_width, 1280);
        assert_eq!(res_left.logical_height, 800);

        let on_top = WindowPlacement {
            x: 160,
            y: -960,
            width: 1280,
            height: 800,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY3".into()),
        };
        let res_top = resolve_window_placement(&on_top, &monitors);
        assert!(!res_top.fell_back_to_primary);
        assert_eq!(res_top.position, Some((160, -960)));
    }

    #[test]
    fn oversized_and_undersized_windows_clamp_to_monitor_work_area() {
        let monitors = [primary_1080p()];

        let oversized = WindowPlacement {
            x: 240,
            y: 150,
            width: 5000,
            height: 3000,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY1".into()),
        };
        let res_big = resolve_window_placement(&oversized, &monitors);
        assert!(!res_big.fell_back_to_primary);
        assert_eq!(res_big.logical_width, 1920);
        assert_eq!(res_big.logical_height, 1040);
        // Since width & height were clamped to fill the work area, origin snaps to (0, 0).
        assert_eq!(res_big.position, Some((0, 0)));

        let undersized = WindowPlacement {
            x: 100,
            y: 100,
            width: 120,
            height: 80,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY1".into()),
        };
        let res_small = resolve_window_placement(&undersized, &monitors);
        assert!(!res_small.fell_back_to_primary);
        assert_eq!(res_small.logical_width, MIN_WINDOW_LOGICAL_WIDTH);
        assert_eq!(res_small.logical_height, MIN_WINDOW_LOGICAL_HEIGHT);
        assert_eq!(res_small.position, Some((100, 100)));
    }

    #[test]
    fn dpi_scaling_clamps_logical_size_and_scales_titlebar_threshold() {
        // Laptop screen: 1920x1020 physical work area at 150% DPI -> 1280x680 logical work area.
        let hidpi_laptop = MonitorWorkArea {
            name: Some(r"\\.\DISPLAY1".into()),
            x: 0,
            y: 0,
            width: 1920,
            height: 1020,
            scale_factor: 1.5,
            is_primary: true,
        };
        // Saved 1280x800 logical window exceeds 680 logical height at 1.5x DPI -> clamp height to 680.
        let saved_tall = WindowPlacement {
            x: 0,
            y: 40,
            width: 1280,
            height: 800,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY1".into()),
        };
        let res_tall = resolve_window_placement(&saved_tall, &[hidpi_laptop]);
        assert!(!res_tall.fell_back_to_primary);
        assert_eq!(res_tall.logical_width, 1280);
        assert_eq!(res_tall.logical_height, 680);
        assert_eq!(res_tall.position, Some((0, 0)));

        // Mixed-DPI setup: 4K primary at 200% (3840x2100 phys = 1920x1050 logical) +
        // left 1080p secondary at 125% (-1920..0 x 0..1040 phys = 1536x832 logical).
        let primary_4k = MonitorWorkArea {
            name: Some(r"\\.\DISPLAY1".into()),
            x: 0,
            y: 0,
            width: 3840,
            height: 2100,
            scale_factor: 2.0,
            is_primary: true,
        };
        let left_125 = MonitorWorkArea {
            name: Some(r"\\.\DISPLAY2".into()),
            x: -1920,
            y: 0,
            width: 1920,
            height: 1040,
            scale_factor: 1.25,
            is_primary: false,
        };
        let mixed = [primary_4k, left_125];

        // 1600x900 logical saved on 125% secondary -> clamped to 1536x832 logical on secondary.
        let on_secondary = WindowPlacement {
            x: -1800,
            y: 60,
            width: 1600,
            height: 900,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY2".into()),
        };
        let res_sec = resolve_window_placement(&on_secondary, &mixed);
        assert!(!res_sec.fell_back_to_primary);
        assert_eq!(res_sec.logical_width, 1536);
        assert_eq!(res_sec.logical_height, 832);
        assert_eq!(res_sec.position, Some((-1920, 0)));

        // On 200% 4K primary, 140 physical px = only 70 logical px (< 120 logical px minimum!) -> fallback.
        let too_far_right_hidpi = WindowPlacement {
            x: 3700,
            y: 100,
            width: 1280,
            height: 800,
            maximized: false,
            monitor: Some(r"\\.\DISPLAY1".into()),
        };
        let res_hidpi_edge = resolve_window_placement(&too_far_right_hidpi, &mixed);
        assert!(res_hidpi_edge.fell_back_to_primary);
        // Centered on 3840x2100 at 2.0x (phys 2560x1600) -> (640, 250).
        assert_eq!(res_hidpi_edge.position, Some((640, 250)));
    }

    #[test]
    fn empty_monitor_list_uses_safe_default_without_forcing_position() {
        let saved = WindowPlacement {
            x: 5000,
            y: 5000,
            width: 4000,
            height: 3000,
            maximized: true,
            monitor: None,
        };
        let res = resolve_window_placement(&saved, &[]);
        assert!(res.fell_back_to_primary);
        assert_eq!(res.position, None);
        assert_eq!(res.logical_width, DEFAULT_WINDOW_LOGICAL_WIDTH);
        assert_eq!(res.logical_height, DEFAULT_WINDOW_LOGICAL_HEIGHT);
        assert!(res.maximized);
    }

    #[cfg(windows)]
    #[test]
    fn win32_monitor_enumeration_returns_valid_work_areas() {
        let entries = win32_enum_monitor_work_areas();
        // On interactive Windows sessions at least one monitor is returned; even on headless CI
        // every returned entry must have positive dimensions.
        for entry in &entries {
            assert!(entry.work_width > 0 && entry.work_height > 0);
        }
    }
}
