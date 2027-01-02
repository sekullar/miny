#![cfg_attr(windows, windows_subsystem = "windows")]
mod claude_probe;
mod clipboard;
mod folder_path;
mod folder_picker;
mod ministur_parse;
mod model_info;
mod prompt_screen;
mod model;
mod remote;
mod remote_view;
mod claude_screen;
mod console;
mod design_demo;
mod room_files;
mod room_host;
mod room_text;
mod sound;
mod transcript_ministur;
mod text_edit;
mod type_guard;
mod updater;
mod usage_bridge;
mod window_bounds;

use std::{
    num::NonZeroU32,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use ade_core::{Cell, Command, CpuPainter, Cursor, Damage, DisplayList, Rect, Rgba};
use ade_sessions::{AgentKind as ProcessAgent, SessionManager, TerminalConfig};
use ade_state::{
    AppState, DEFAULT_SAVE_DEBOUNCE, StateLoadOutcome, StateSaver, WindowPlacement,
    default_state_path, load_state,
};
use ade_term::alacritty_terminal::{grid::Dimensions, term::cell::Flags};
use ade_ui::{
    ANIMATION_FRAME_INTERVAL_MS, CODE_INPUT_HEIGHT, MotionDamage, Toast, ToastTone, WindowLayout,
    active_overlay_damage_rects, render_main_regions, render_main_with_terminal,
    terminal_grid_rect,
    theme::{TERMINAL_CELL_WIDTH, TERMINAL_LINE_HEIGHT, Theme},
};
use ade_usage::{AgyFetchError, AgyQuotaSnapshot, LocalUsageTracker, USAGE_POLL_INTERVAL};

/// Slow status poll while the window is hidden and a Claude session is busy (finish sound).
const HIDDEN_FINISH_POLL_INTERVAL: Duration = Duration::from_secs(3);
/// Quotas refresh by themselves while the window is visible (no tokens are used).
const AUTO_QUOTA_INTERVAL: Duration = Duration::from_secs(180);
/// Repeated failures slow the automatic refresh down (3 min -> up to 24 min).
const AUTO_QUOTA_MAX_BACKOFF_SHIFT: u32 = 3;
use model::{
    AppEvent, AppKey, AppModel, DamageKind, Effects, KeyMods, TerminalView, apply_damage,
    should_sample_sessions,
};
use softbuffer::{Context, Surface};
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalPosition},
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{Window, WindowId},
};
#[cfg(target_os = "windows")]
use winit::platform::windows::WindowAttributesExtWindows;

#[derive(Debug)]
enum Wake {
    Terminal,
    AgyUsage(Result<AgyQuotaSnapshot, AgyFetchError>),
    ClaudeUsageProbe(Result<ade_usage::ClaudeQuotaSummary, ade_usage::ClaudeProbeError>),
    FolderPicked(folder_picker::FolderPickOutcome),
    UpdateCheck(Result<Option<updater::UpdateOffer>, String>),
    UpdateStaged(Result<(), String>),
    Remote(remote::RemoteWake),
}

#[cfg(test)]
type FrameData = (DisplayList, Vec<Vec<Cell>>, (usize, usize), (usize, usize));

struct App {
    proxy: EventLoopProxy<Wake>,
    wake_pending: Arc<AtomicBool>,
    agy_refresh_in_flight: Arc<AtomicBool>,
    claude_probe_in_flight: Arc<AtomicBool>,
    /// Phoneix bridge threads; only exists while remote management is switched on.
    remote_runtime: Option<remote::Runtime>,
    last_auto_quota: Instant,
    auto_quota_failures: u32,
    folder_dialog_in_flight: Arc<AtomicBool>,
    folder_picker: Arc<dyn folder_picker::FolderPickerProvider>,
    clipboard: Arc<dyn clipboard::ClipboardProvider>,
    usage_tracker: LocalUsageTracker,
    state_saver: StateSaver,
    startup_state: Option<AppState>,
    startup_state_notice: Option<(String, String)>,
    model: AppModel,
    window: Option<Arc<Window>>,
    context: Option<Context<Arc<Window>>>,
    surface: Option<Surface<Arc<Window>, Arc<Window>>>,
    painter: Option<CpuPainter>,
    mods: ModifiersState,
    dirty: bool,
    full_damage: bool,
    terminal_dirty: bool,
    header_damage: bool,
    motion_damage: MotionDamage,
    last_motion_tick: Instant,
    last_draw: Instant,
    last_draw_started: Instant,
    size: (u32, u32),
    dpi: f32,
    key_started: Option<Instant>,
    chrome_layout: Option<WindowLayout>,
    last_pointer: (f64, f64),
    wheel_accum_y: f64,
    last_wheel_at: Instant,
    screenshot_saved: bool,
    last_wake: Instant,
    wake_burst: u8,
    stream_mode_until: Instant,
    last_caret_on: bool,
    last_ram_sample: Instant,
    last_usage_poll: Instant,
    frame_count: u64,
}

fn wake_callback(
    proxy: EventLoopProxy<Wake>,
    pending: Arc<AtomicBool>,
) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        if pending
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
            && proxy.send_event(Wake::Terminal).is_err()
        {
            pending.store(false, Ordering::Release);
        }
    })
}

fn map_winit_key(key: &Key) -> AppKey {
    match key {
        Key::Named(NamedKey::Enter) => AppKey::Enter,
        Key::Named(NamedKey::Escape) => AppKey::Escape,
        Key::Named(NamedKey::Backspace) => AppKey::Backspace,
        Key::Named(NamedKey::Delete) => AppKey::Delete,
        Key::Named(NamedKey::Space) => AppKey::Space,
        Key::Named(NamedKey::ArrowLeft) => AppKey::Left,
        Key::Named(NamedKey::ArrowRight) => AppKey::Right,
        Key::Named(NamedKey::ArrowUp) => AppKey::Up,
        Key::Named(NamedKey::ArrowDown) => AppKey::Down,
        Key::Named(NamedKey::Home) => AppKey::Home,
        Key::Named(NamedKey::End) => AppKey::End,
        Key::Named(NamedKey::PageUp) => AppKey::PageUp,
        Key::Named(NamedKey::PageDown) => AppKey::PageDown,
        Key::Named(NamedKey::Tab) => AppKey::Tab,
        Key::Character(c) => AppKey::Char(c.to_string()),
        _ => AppKey::Other,
    }
}

fn map_winit_mods(mods: ModifiersState) -> KeyMods {
    KeyMods {
        ctrl: mods.control_key(),
        shift: mods.shift_key(),
        alt: mods.alt_key(),
    }
}

fn mono_color(c: ade_term::alacritty_terminal::vte::ansi::Color, theme: &Theme) -> Rgba {
    use ade_term::alacritty_terminal::vte::ansi::{Color, NamedColor};
    let tp = &theme.colors.terminal;
    match c {
        Color::Spec(s) => Rgba::rgb(s.r, s.g, s.b),
        Color::Indexed(i) => tp.indexed(i),
        Color::Named(n) => match n {
            NamedColor::Foreground | NamedColor::BrightForeground => tp.fg,
            NamedColor::Background => tp.bg,
            NamedColor::Cursor => tp.cursor,
            _ => tp.ansi[(n as usize).min(15)],
        },
    }
}

fn terminal_grid_for_session(
    session: &ade_term::Session,
    view: &mut TerminalView,
    theme: &Theme,
) -> (Vec<Vec<Cell>>, (usize, usize), usize, usize, usize) {
    let selection = view.selection;
    let mut term = session.term.lock();
    let history_size = if term
        .mode()
        .contains(ade_term::alacritty_terminal::term::TermMode::ALT_SCREEN)
    {
        view.user_scrolled_up = false;
        view.scroll = 0;
        view.scroll_spring.snap(0.0);
        0
    } else {
        let mut offset = term.grid().display_offset();
        if !view.user_scrolled_up && offset != 0 {
            term.scroll_display(ade_term::alacritty_terminal::grid::Scroll::Bottom);
            offset = 0;
        } else if offset == 0 && !view.scroll_spring.is_animating() {
            view.user_scrolled_up = false;
        }
        view.scroll = offset;
        term.grid().history_size()
    };
    let scroll = view.scroll;
    let content = term.renderable_content();
    let cols = term.columns();
    let rows = term.screen_lines();
    view.history_size = history_size;
    view.visible_lines = rows;
    let mut grid = vec![
        vec![
            Cell {
                ch: ' ',
                fg: theme.colors.text_govde,
                bg: None,
                bold: false,
                italic: false,
                underline: false,
                inverse: false,
            };
            cols
        ];
        rows
    ];
    for item in content.display_iter {
        let Some(y) = display_row(item.point.line.0, scroll, rows) else {
            continue;
        };
        let x = item.point.column.0;
        if x >= cols {
            continue;
        }
        let flags = item.flags;
        let selected = selection.is_some_and(|((y0, x0), (y1, x1))| {
            let (start, end) = if (y0, x0) <= (y1, x1) {
                ((y0, x0), (y1, x1))
            } else {
                ((y1, x1), (y0, x0))
            };
            let row = item.point.line.0;
            row > start.0 && row < end.0
                || (row == start.0 && row == end.0 && x >= start.1 && x <= end.1)
                || (row == start.0 && row < end.0 && x >= start.1)
                || (row == end.0 && row > start.0 && x <= end.1)
        });
        let inverse = flags.contains(Flags::INVERSE) ^ selected;
        grid[y][x] = Cell {
            ch: if item.c == '\0' { ' ' } else { item.c },
            fg: mono_color(item.fg, theme),
            bg: Some(if selected {
                theme.colors.terminal.selection_bg
            } else {
                mono_color(item.bg, theme)
            }),
            bold: flags.contains(Flags::BOLD),
            italic: flags.contains(Flags::ITALIC),
            underline: flags.contains(Flags::UNDERLINE),
            inverse,
        };
    }
    let cursor = if scroll == 0 {
        (
            content.cursor.point.line.0.max(0) as usize,
            content.cursor.point.column.0,
        )
    } else {
        (usize::MAX, content.cursor.point.column.0)
    };
    (grid, cursor, cols, rows, history_size)
}

fn hash_terminal_rows(rows: &[Vec<Cell>], cursor: (usize, usize)) -> Vec<u64> {
    use std::hash::{Hash, Hasher};
    rows.iter()
        .enumerate()
        .map(|(i, r)| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for c in r {
                c.ch.hash(&mut h);
                (c.fg.0, c.fg.1, c.fg.2, c.fg.3).hash(&mut h);
                c.bg.map(|v| (v.0, v.1, v.2, v.3)).hash(&mut h);
                (c.bold, c.italic, c.underline, c.inverse).hash(&mut h);
            }
            if i == cursor.0 {
                cursor.1.hash(&mut h);
            }
            h.finish()
        })
        .collect()
}

fn scaled_cell_metrics(scale: f32) -> (f32, f32) {
    let s = scale.clamp(0.75, 1.5);
    (TERMINAL_CELL_WIDTH * s, TERMINAL_LINE_HEIGHT * s)
}

/// Size to draw at, or `None` when there is nothing to draw. Windows reports a small non-zero
/// client area (about 160x28) for a minimized borderless window, so checking for zero is not
/// enough: laying out at that size would squeeze the live terminal grid down to a single column.
fn drawable_size(
    size: winit::dpi::PhysicalSize<u32>,
    minimized: bool,
) -> Option<winit::dpi::PhysicalSize<u32>> {
    (!minimized && size.width > 0 && size.height > 0).then_some(size)
}

fn scaled_grid_capacity(content_rect: Rect, cell_w: f32, cell_h: f32) -> (usize, usize) {
    let grid = terminal_grid_rect(content_rect);
    let cols = (grid.w / cell_w).floor().max(1.0) as usize;
    let rows = (grid.h / cell_h).floor().max(1.0) as usize;
    (cols, rows)
}

fn build_model_frame_with_regions(
    model: &mut AppModel,
    painter: &mut CpuPainter,
    w: u32,
    h: u32,
    dpi: f32,
    dirty_rects: &[Rect],
    include_terminal: bool,
) -> (DisplayList, Vec<u64>, (usize, usize), (usize, usize)) {
    let theme = model.active_theme();
    if !include_terminal {
        let mut dl = DisplayList::default();
        render_main_regions(
            &mut dl,
            painter,
            &theme,
            &model.ui,
            w as f32 / dpi,
            h as f32 / dpi,
            dpi,
            dirty_rects,
            |_, _, _| {},
        );
        return (dl, Vec::new(), (usize::MAX, usize::MAX), (0, 0));
    }
    let (cell_w, cell_h) = scaled_cell_metrics(model.settings.terminal_font_scale());
    let (grid, cursor, cols, rows, history_size) = if let Some(active_id) = model.active_session
        && let Some(managed) = model.manager.session(active_id)
        && managed.info.tab_open
        && let Some(terminal) = managed.terminal()
        && let Some(view) = model.views.get_mut(&active_id)
    {
        let res = terminal_grid_for_session(terminal, view, &theme);
        if matches!(model.ui.content, ade_ui::MainContent::ExternalTerminal { .. }) {
            model.ui.terminal_scroll_offset = view.scroll;
            model.ui.terminal_scroll_history = res.4;
            model.ui.terminal_scroll_visible = res.3;
        }
        res
    } else {
        (Vec::new(), (usize::MAX, usize::MAX), 0, 0, 0)
    };
    let _ = history_size;
    let layout_probe = ade_ui::compute_main_layout_with_dpi(
        painter,
        &model.ui,
        w as f32 / dpi,
        h as f32 / dpi,
        dpi,
    );
    let (visible_cols, visible_rows) = scaled_grid_capacity(layout_probe.content, cell_w, cell_h);
    let cursor_opt = (cursor.0 < visible_rows && cursor.1 < visible_cols).then_some(Cursor {
        row: cursor.0,
        col: cursor.1,
        color: theme.colors.accent_nane,
    });
    let cursor_pos = cursor_opt.map_or((usize::MAX, usize::MAX), |c| (c.row, c.col));
    // Zero-copy fast path when terminal grid already matches visible capacity (99.9% of scroll frames).
    let term_rows = if rows == visible_rows && cols == visible_cols {
        grid
    } else {
        let mut padded = vec![Vec::with_capacity(visible_cols); visible_rows];
        for (y, row) in padded.iter_mut().enumerate() {
            for x in 0..visible_cols {
                if let Some(cell) = grid.get(y).and_then(|r| r.get(x)) {
                    row.push(cell.clone());
                } else {
                    row.push(Cell {
                        ch: ' ',
                        fg: theme.colors.text_govde,
                        bg: None,
                        bold: false,
                        italic: false,
                        underline: false,
                        inverse: false,
                    });
                }
            }
        }
        padded
    };
    let row_hashes = if term_rows.is_empty() {
        Vec::new()
    } else {
        hash_terminal_rows(&term_rows, cursor_pos)
    };
    let mut dl = DisplayList::default();
    render_main_regions(
        &mut dl,
        painter,
        &theme,
        &model.ui,
        w as f32 / dpi,
        h as f32 / dpi,
        dpi,
        dirty_rects,
        |dl, _, r| {
            dl.push(Command::PushClip(r));
            dl.push(terminal_grid_command_scaled(
                terminal_grid_rect(r),
                cell_w,
                cell_h,
                term_rows,
                cursor_opt,
            ));
            dl.push(Command::PopClip);
        },
    );
    (dl, row_hashes, cursor_pos, (cols, rows))
}

#[cfg(test)]
fn build_model_frame(
    model: &mut AppModel,
    painter: &mut CpuPainter,
    w: u32,
    h: u32,
    dpi: f32,
) -> FrameData {
    let theme = model.active_theme();
    let (grid, _, _, _, _) = if let Some(active_id) = model.active_session
        && let Some(managed) = model.manager.session(active_id)
        && managed.info.tab_open
        && let Some(terminal) = managed.terminal()
        && let Some(view) = model.views.get_mut(&active_id)
    {
        terminal_grid_for_session(terminal, view, &theme)
    } else {
        (Vec::new(), (usize::MAX, usize::MAX), 0, 0, 0)
    };
    let (dl, _hashes, cursor, dims) =
        build_model_frame_with_regions(model, painter, w, h, dpi, &[], true);
    (dl, grid, cursor, dims)
}

#[inline]
fn rects_overlap(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
}

fn copy_rgba_to_xrgb_rects(
    pixels: &[u8],
    buf: &mut [u32],
    width: u32,
    height: u32,
    rects: &[softbuffer::Rect],
) -> u64 {
    let w_usize = width as usize;
    let mut copied = 0u64;
    for r in rects {
        let x0 = (r.x.min(width)) as usize;
        let x1 = (r.x.saturating_add(r.width.get()).min(width)) as usize;
        let y0 = (r.y.min(height)) as usize;
        let y1 = (r.y.saturating_add(r.height.get()).min(height)) as usize;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let span = x1 - x0;
        for y in y0..y1 {
            let row_off = y * w_usize + x0;
            let dst = &mut buf[row_off..row_off + span];
            let src = &pixels[row_off * 4..(row_off + span) * 4];
            for (d, px) in dst.iter_mut().zip(src.as_chunks::<4>().0) {
                *d = (u32::from(px[0]) << 16) | (u32::from(px[1]) << 8) | u32::from(px[2]);
            }
        }
        copied += (span as u64) * ((y1 - y0) as u64);
    }
    copied
}

impl App {
    fn request_redraw(&mut self, kind: DamageKind) {
        if kind == DamageKind::Header {
            self.header_damage = true;
        }
        if matches!(kind, DamageKind::Terminal | DamageKind::Chrome) {
            self.terminal_dirty = true;
        }
        apply_damage(kind, &mut self.dirty, &mut self.full_damage);
    }

    fn owner_hwnd(&self) -> Option<isize> {
        #[cfg(windows)]
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let window = self.window.as_ref()?;
            let handle = window.window_handle().ok()?;
            match handle.as_raw() {
                RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
                _ => None,
            }
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Background update check: one GitHub request, at most every 12 h (see `updater`).
    fn spawn_update_check(&self) {
        static STARTED: AtomicBool = AtomicBool::new(false);
        if cfg!(test) || STARTED.swap(true, Ordering::AcqRel) || updater::disabled() {
            return;
        }
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new()
            .name("miny-update-check".into())
            .spawn(move || {
                // Stay out of the way of start-up work.
                std::thread::sleep(Duration::from_secs(25));
                if !updater::check_due() {
                    return;
                }
                let _ = proxy.send_event(Wake::UpdateCheck(updater::fetch_latest()));
            });
    }

    /// Download + verify + stage the installer on a worker thread.
    fn spawn_update_stage(&self, offer: updater::UpdateOffer) {
        let proxy = self.proxy.clone();
        let Some(dir) = updater::installed_dir() else {
            let _ = proxy.send_event(Wake::UpdateStaged(Err(
                "Bu kopya kurulu sürüm değil; yeni sürümü GitHub'dan indir".into(),
            )));
            return;
        };
        let pid = std::process::id();
        let spawned = std::thread::Builder::new()
            .name("miny-update-stage".into())
            .spawn(move || {
                let _ = proxy.send_event(Wake::UpdateStaged(updater::stage_update(&offer, &dir, pid)));
            });
        if spawned.is_err() {
            let _ = self.proxy.send_event(Wake::UpdateStaged(Err(
                "Güncelleme iş parçacığı başlatılamadı".into(),
            )));
        }
    }
    fn spawn_folder_picker(&self, initial_dir: Option<PathBuf>) {
        if self
            .folder_dialog_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let owner_hwnd = self.owner_hwnd();
        let proxy = self.proxy.clone();
        let picker = self.folder_picker.clone();
        let in_flight = self.folder_dialog_in_flight.clone();
        let spawned = std::thread::Builder::new()
            .name("miny-folder-picker".into())
            .spawn(move || {
                let outcome = picker.pick_folder(owner_hwnd, initial_dir);
                in_flight.store(false, Ordering::Release);
                let _ = proxy.send_event(Wake::FolderPicked(outcome));
            });
        if let Err(err) = spawned {
            self.folder_dialog_in_flight.store(false, Ordering::Release);
            let _ = self.proxy.send_event(Wake::FolderPicked(
                folder_picker::FolderPickOutcome::Failed(err.to_string()),
            ));
        }
    }

    fn trigger_agy_refresh(&self) {
        if self
            .agy_refresh_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let proxy = self.proxy.clone();
        let in_flight = self.agy_refresh_in_flight.clone();
        let _ = std::thread::Builder::new()
            .name("miny-agy-usage".into())
            .spawn(move || {
                let result = ade_usage::fetch_agy_usage(ade_usage::DEFAULT_AGY_TIMEOUT);
                in_flight.store(false, Ordering::Release);
                let _ = proxy.send_event(Wake::AgyUsage(result));
            });
    }

    fn trigger_claude_probe(&mut self, silent: bool) {
        if !self.model.settings.claude_status_enabled
            || !self.model.settings.claude_probe_without_message
        {
            return;
        }
        if self
            .claude_probe_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        if !silent {
            self.model.ui.claude_quota_probing = true;
        }
        let preferred_cwd = self
            .model
            .manager
            .sessions()
            .iter()
            .find(|s| s.info.agent == ProcessAgent::Claude && s.info.cwd.is_dir())
            .map(|s| s.info.cwd.clone())
            .or_else(|| {
                self.model
                    .recent_folders
                    .iter()
                    .map(PathBuf::from)
                    .find(|p| p.is_dir())
            });
        let proxy = self.proxy.clone();
        let in_flight = self.claude_probe_in_flight.clone();
        let _ = std::thread::Builder::new()
            .name("miny-claude-usage".into())
            .spawn(move || {
                let result = claude_probe::ClaudeProbeConfig::for_system_claude(
                    preferred_cwd.as_deref(),
                )
                .and_then(|cfg| claude_probe::run_claude_usage_probe(&cfg));
                in_flight.store(false, Ordering::Release);
                let _ = proxy.send_event(Wake::ClaudeUsageProbe(result));
            });
    }

    fn poll_local_usage(&mut self, el: &ActiveEventLoop) {
        self.last_usage_poll = Instant::now();
        if let Some(snapshot) = self.usage_tracker.poll_local() {
            let _ = self.dispatch(AppEvent::UsageUpdated(Box::new(snapshot)), el);
        }
    }

    fn record_window_geometry(&mut self, el: &ActiveEventLoop) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        if window.is_minimized().unwrap_or(false) {
            return;
        }
        let dpi = window.scale_factor();
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let pos = window
            .outer_position()
            .unwrap_or(PhysicalPosition::new(0, 0));
        let placement = WindowPlacement {
            x: pos.x,
            y: pos.y,
            width: ((f64::from(size.width) / dpi).round() as u32).clamp(320, 16_384),
            height: ((f64::from(size.height) / dpi).round() as u32).clamp(240, 16_384),
            maximized: window.is_maximized(),
            monitor: window.current_monitor().and_then(|m| m.name()),
        };
        let _ = self.dispatch(AppEvent::WindowGeometryChanged(placement), el);
    }

    fn apply_effects(&mut self, effects: Effects, el: &ActiveEventLoop) {
        self.request_redraw(effects.damage);
        if let Some(layout) = self.chrome_layout {
            self.model.sync_motion_layout(&layout);
        }
        if let Some(enabled) = effects.claude_status_changed
            && let Some(snapshot) = self.usage_tracker.set_claude_enabled(enabled)
        {
            let _ = self.dispatch(AppEvent::UsageUpdated(Box::new(snapshot)), el);
        }
        if effects.terminal_font_scale_changed {
            self.request_redraw(DamageKind::Chrome);
        }
        if effects.rescan_local_usage
            && let Some(snapshot) = self.usage_tracker.force_rescan_local()
        {
            let _ = self.dispatch(AppEvent::UsageUpdated(Box::new(snapshot)), el);
        }
        if effects.refresh_agy_quota {
            self.trigger_agy_refresh();
        }
        if effects.refresh_claude_quota {
            self.trigger_claude_probe(false);
        }
        if let Some(initial_dir) = effects.open_folder_dialog {
            self.spawn_folder_picker(initial_dir);
        }
        if let Some(offer) = effects.start_update {
            self.spawn_update_stage(offer);
        }
        if let Some(url) = effects.open_url {
            updater::open_release_page(&url);
        }
        if let Some(text) = effects.copy_text {
            self.clipboard.write_text(&text);
        }
        if effects.request_paste {
            self.paste(el);
        }
        if effects.minimize_window
            && let Some(window) = &self.window
        {
            window.set_minimized(true);
        }
        if effects.toggle_maximize
            && let Some(window) = &self.window
        {
            window.set_maximized(!window.is_maximized());
        }
        if effects.drag_window
            && let Some(window) = &self.window
        {
            let _ = window.drag_window();
        }
        if effects.exit_app {
            let final_snapshot = self
                .model
                .exit_state_snapshot
                .take()
                .unwrap_or_else(|| self.model.snapshot_persisted_state());
            let _ = self
                .state_saver
                .flush_now(self.model.state_revision.wrapping_add(1), || final_snapshot);
            el.exit();
        }
    }

    fn dispatch(&mut self, event: AppEvent, el: &ActiveEventLoop) -> Effects {
        let effects = self.model.reduce(event);
        self.apply_effects(effects.clone(), el);
        // A finished session rings right away, not at the next event-loop wake-up.
        if self.model.take_sound_request() {
            sound::play_finished();
        }
        self.sync_remote_runtime();
        effects
    }

    /// Start or stop the Phoneix bridge threads to match the setting, and push pending hints.
    fn sync_remote_runtime(&mut self) {
        let wanted = self.model.remote_enabled();
        if wanted && self.remote_runtime.is_none() {
            let proxy = self.proxy.clone();
            self.remote_runtime = Some(remote::Runtime::start(Arc::new(move |wake| {
                let _ = proxy.send_event(Wake::Remote(wake));
            })));
        } else if !wanted {
            self.remote_runtime = None;
        }
        if let Some(runtime) = &self.remote_runtime {
            for wire in self.model.take_remote_pushes(remote::now_ms()) {
                runtime.push(wire);
            }
        }
    }

    fn paste(&mut self, el: &ActiveEventLoop) {
        let content = self.clipboard.read();
        let _ = self.dispatch(AppEvent::PasteContent(content), el);
    }

    fn draw(&mut self) {
        let Some(window) = self.window.as_ref().cloned() else {
            return;
        };
        // Also paces redraw requests that are skipped while minimized.
        self.last_draw_started = Instant::now();
        let Some(size) = drawable_size(
            window.inner_size(),
            window.is_minimized().unwrap_or(false),
        ) else {
            return;
        };
        let dpi = window.scale_factor() as f32;
        let (cell_w, cell_h) = scaled_cell_metrics(self.model.settings.terminal_font_scale());
        let size_changed = self.size != (size.width, size.height);
        if size_changed || (self.dpi - dpi).abs() > f32::EPSILON {
            self.size = (size.width, size.height);
            self.dpi = dpi;
            self.painter
                .as_mut()
                .unwrap()
                .resize(size.width, size.height, dpi);
            let (cols, rows) = scaled_grid_capacity(
                ade_ui::terminal_rect_from_physical(size.width, size.height, dpi),
                cell_w,
                cell_h,
            );
            let effects = self.model.reduce(AppEvent::ViewportResized {
                cols: cols as u16,
                rows: rows as u16,
                cell_width: (cell_w * dpi).round() as u16,
                cell_height: (cell_h * dpi).round() as u16,
            });
            self.request_redraw(effects.damage);
            if size_changed && let Some(s) = self.surface.as_mut() {
                let _ = s.resize(
                    NonZeroU32::new(size.width).unwrap(),
                    NonZeroU32::new(size.height).unwrap(),
                );
            }
        }
        let layout = ade_ui::compute_main_layout_with_dpi(
            self.painter.as_mut().unwrap(),
            &self.model.ui,
            size.width as f32 / dpi,
            size.height as f32 / dpi,
            dpi,
        );
        self.chrome_layout = Some(layout);
        self.model.sync_motion_layout(&layout);
        let (wanted_cols, wanted_rows) = scaled_grid_capacity(layout.content, cell_w, cell_h);
        self.model
            .ensure_active_size(wanted_cols as u16, wanted_rows as u16);

        let mut motion_rects = collect_motion_damage_rects(self.motion_damage, &layout);
        if !self.full_damage && self.motion_damage.overlay {
            let mut ov_rects = active_overlay_damage_rects(
                self.painter.as_mut().unwrap(),
                &layout,
                &self.model.ui,
            );
            if ov_rects.is_empty() {
                self.full_damage = true;
            } else {
                motion_rects.append(&mut ov_rects);
            }
        }
        let mut pre_dirty = motion_rects.clone();
        if self.header_damage {
            pre_dirty.push(layout.tab_bar);
        }
        let need_terminal = self.full_damage
            || self.terminal_dirty
            || pre_dirty.iter().any(|r| rects_overlap(*r, layout.content));

        let mut painter = self.painter.take().unwrap();
        let mut content_only_regions = Vec::new();
        let region_slice: &[Rect] = if self.full_damage {
            &[]
        } else if self.terminal_dirty {
            content_only_regions.push(layout.content);
            if self.header_damage {
                content_only_regions.push(layout.tab_bar);
            }
            content_only_regions.extend_from_slice(&motion_rects);
            &content_only_regions
        } else {
            &pre_dirty
        };
        let (dl, hashes, _cursor, (_cols, _rows)) = build_model_frame_with_regions(
            &mut self.model,
            &mut painter,
            size.width,
            size.height,
            dpi,
            region_slice,
            need_terminal,
        );
        self.painter = Some(painter);

        let changed = if need_terminal && !hashes.is_empty() {
            if let Some(active_id) = self.model.active_session
                && let Some(view) = self.model.views.get_mut(&active_id)
            {
                let changed = (0..hashes.len())
                    .filter(|&i| view.hashes.get(i) != Some(&hashes[i]))
                    .collect::<Vec<_>>();
                view.hashes = hashes;
                changed
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let scrollbar_dirty = !self.full_damage
            && self.terminal_dirty
            && self.model.ui.terminal_scroll_history > 0;
        let scrollbar_lane = Rect::new(
            (layout.content.x + layout.content.w - ade_ui::SCROLLBAR_HIT_W).max(layout.content.x),
            layout.content.y,
            ade_ui::SCROLLBAR_HIT_W.min(layout.content.w),
            layout.content.h,
        );
        let mut dmg = Damage::default();
        if self.full_damage {
            dmg.add(Rect::new(
                0.,
                0.,
                size.width as f32 / dpi,
                size.height as f32 / dpi,
            ));
        } else {
            if self.header_damage {
                dmg.add(layout.tab_bar);
            }
            for mr in &motion_rects {
                dmg.add(*mr);
            }
            for (start, end) in changed_row_ranges(&changed) {
                dmg.add(Rect::new(
                    layout.content.x,
                    layout.content.y + start as f32 * cell_h,
                    layout.content.w,
                    (end - start) as f32 * cell_h,
                ));
            }
            if scrollbar_dirty {
                dmg.add(scrollbar_lane);
            }
        }
        if let Some(p) = &mut self.painter {
            p.render(&dl, &dmg);
            if !self.screenshot_saved
                && self.full_damage
                && let Some(path) = std::env::var_os("MINY_SCREENSHOT")
            {
                let _ = p.save_png(PathBuf::from(path));
                self.screenshot_saved = true;
            }
        }
        let Some(surface) = &mut self.surface else {
            return;
        };
        let Ok(mut buf) = surface.buffer_mut() else {
            return;
        };
        let mut present_rects = if self.full_damage {
            vec![softbuffer::Rect {
                x: 0,
                y: 0,
                width: NonZeroU32::new(size.width).unwrap(),
                height: NonZeroU32::new(size.height).unwrap(),
            }]
        } else {
            changed_rects_scaled(
                &changed,
                layout.content,
                size.width,
                size.height,
                dpi,
                cell_h,
            )
        };
        if !self.full_damage {
            if self.header_damage
                && let Some(sr) = logical_to_softbuffer_rect(layout.tab_bar, size.width, size.height, dpi)
            {
                present_rects.push(sr);
            }
            for mr in &motion_rects {
                if let Some(sr) = logical_to_softbuffer_rect(*mr, size.width, size.height, dpi) {
                    present_rects.push(sr);
                }
            }
            if scrollbar_dirty
                && let Some(sr) =
                    logical_to_softbuffer_rect(scrollbar_lane, size.width, size.height, dpi)
            {
                present_rects.push(sr);
            }
        }
        if let Some(p) = &self.painter {
            let pixels = p.pixels().data();
            let _ = copy_rgba_to_xrgb_rects(pixels, &mut buf, size.width, size.height, &present_rects);
        }
        if present_rects.is_empty() {
            let _ = buf.present();
        } else {
            let _ = buf.present_with_damage(&present_rects);
        }
        self.frame_count = self.frame_count.saturating_add(1);
        self.full_damage = false;
        self.terminal_dirty = false;
        self.header_damage = false;
        self.motion_damage = MotionDamage::default();
        self.last_draw = Instant::now();
        if let Some(started) = self.key_started.take()
            && let Some(path) = std::env::var_os("MINY_LATENCY_FILE")
        {
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            let _ = std::fs::write(PathBuf::from(path), format!("{ms:.3}\n"));
        }
    }

    fn send_key(&mut self, key: &Key, text: Option<&str>, mods: KeyMods) {
        let app_cursor = self.model.active_app_cursor_mode();
        let is_agent = self.model.active_is_agent_session();
        if let Some(bytes) = encode_terminal_key(key, text, mods, app_cursor, is_agent) {
            let was_scrolled = self.model.ui.terminal_scroll_offset > 0;
            self.model.write_active_input(&bytes);
            if was_scrolled {
                self.request_redraw(DamageKind::Chrome);
            }
        }
    }
}

/// Accumulate fractional touchpad (`PixelDelta` / `LineDelta`) scroll gestures into discrete
/// wheel steps without dropping small smooth gestures or bleeding across direction reversals.
pub(crate) fn accumulate_wheel_steps(
    accum: &mut f64,
    last_at: &mut Instant,
    now: Instant,
    delta_steps: f64,
) -> i32 {
    if !delta_steps.is_finite() || delta_steps == 0.0 {
        return 0;
    }
    if now.saturating_duration_since(*last_at) > Duration::from_millis(250)
        || (*accum != 0.0 && accum.signum() != delta_steps.signum())
    {
        *accum = 0.0;
    }
    *last_at = now;
    *accum += delta_steps;
    let whole = accum.trunc() as i32;
    if whole != 0 {
        *accum -= f64::from(whole);
    }
    whole
}

/// Never filter OS key-repeat events (`event.repeat == true`): holding Ctrl+Backspace or
/// navigation keys must forward every OS repeat tick at the system's configured repeat rate.
#[inline]
pub(crate) fn should_process_key_event(state: ElementState, _repeat: bool) -> bool {
    state == ElementState::Pressed
}

#[allow(clippy::collapsible_if)]
pub(crate) fn encode_terminal_key(
    key: &Key,
    text: Option<&str>,
    mods: KeyMods,
    app_cursor: bool,
    is_agent_session: bool,
) -> Option<Vec<u8>> {
    // 1. Windows AltGr (`Ctrl+Alt` + printable non-control text such as `@`, `{`, `}`, `[`, `]`,
    //    `\`, `€`, `~`, `|`, `₺`): always forward verbatim before any Ctrl-modifier shortcuts!
    if mods.ctrl
        && mods.alt
        && let Some(t) = text
        && !t.is_empty()
        && !t.chars().any(char::is_control)
    {
        return Some(t.as_bytes().to_vec());
    }

    // 2. Multiline Enter shortcuts in agent sessions (Claude Code, Codex CLI, agy):
    //    Both Shift+Enter and Ctrl+Enter send LF (0x0A, equivalent to Ctrl+J) without needing
    //    Kitty CSI-u negotiation. Plain Shell keeps CR (0x0D).
    if matches!(key, Key::Named(NamedKey::Enter))
        && (mods.shift || mods.ctrl)
        && !mods.alt
        && is_agent_session
    {
        return Some(vec![b'\n']);
    }

    // 3. Word-editing & modified navigation keys (Ctrl / Alt / Shift modifiers on named keys).
    match key {
        // Ctrl+Backspace -> delete previous word (`Ctrl+W`, 0x17) in both Agent TUIs and Shell/PSReadLine.
        // Alt+Backspace -> Meta+Backspace (`ESC DEL`, `\x1b\x7f`).
        Key::Named(NamedKey::Backspace) if mods.ctrl && !mods.alt => {
            return Some(vec![0x17]);
        }
        Key::Named(NamedKey::Backspace) if mods.alt && !mods.ctrl => {
            return Some(vec![0x1b, 0x7f]);
        }
        // Ctrl+Delete / Alt+Delete -> delete next word (`ESC d` in Agent TUIs; `CSI 3;5~`/`CSI 3;3~` in Shell).
        Key::Named(NamedKey::Delete) if mods.ctrl && !mods.alt => {
            return Some(if is_agent_session {
                b"\x1bd".to_vec()
            } else {
                b"\x1b[3;5~".to_vec()
            });
        }
        Key::Named(NamedKey::Delete) if mods.alt && !mods.ctrl => {
            return Some(if is_agent_session {
                b"\x1bd".to_vec()
            } else {
                b"\x1b[3;3~".to_vec()
            });
        }
        // Ctrl+Left / Ctrl+Right -> word jump (`ESC b`/`ESC f` in Agent TUIs; `CSI 1;5D`/`CSI 1;5C` in Shell).
        Key::Named(NamedKey::ArrowLeft) if mods.ctrl && !mods.alt => {
            return Some(if is_agent_session {
                b"\x1bb".to_vec()
            } else {
                b"\x1b[1;5D".to_vec()
            });
        }
        Key::Named(NamedKey::ArrowRight) if mods.ctrl && !mods.alt => {
            return Some(if is_agent_session {
                b"\x1bf".to_vec()
            } else {
                b"\x1b[1;5C".to_vec()
            });
        }
        // Alt+Left / Alt+Right -> word jump (`ESC b` / `ESC f`) everywhere.
        Key::Named(NamedKey::ArrowLeft) if mods.alt && !mods.ctrl => {
            return Some(b"\x1bb".to_vec());
        }
        Key::Named(NamedKey::ArrowRight) if mods.alt && !mods.ctrl => {
            return Some(b"\x1bf".to_vec());
        }
        // Ctrl+Up / Ctrl+Down -> standard xterm CSI 1;5A / 1;5B.
        Key::Named(NamedKey::ArrowUp) if mods.ctrl && !mods.alt => {
            return Some(b"\x1b[1;5A".to_vec());
        }
        Key::Named(NamedKey::ArrowDown) if mods.ctrl && !mods.alt => {
            return Some(b"\x1b[1;5B".to_vec());
        }
        // Shift+Arrows -> standard xterm CSI 1;2{A,B,C,D}.
        Key::Named(NamedKey::ArrowUp) if mods.shift && !mods.ctrl && !mods.alt => {
            return Some(b"\x1b[1;2A".to_vec());
        }
        Key::Named(NamedKey::ArrowDown) if mods.shift && !mods.ctrl && !mods.alt => {
            return Some(b"\x1b[1;2B".to_vec());
        }
        Key::Named(NamedKey::ArrowRight) if mods.shift && !mods.ctrl && !mods.alt => {
            return Some(b"\x1b[1;2C".to_vec());
        }
        Key::Named(NamedKey::ArrowLeft) if mods.shift && !mods.ctrl && !mods.alt => {
            return Some(b"\x1b[1;2D".to_vec());
        }
        // Ctrl+Home / Ctrl+End (when forwarded, e.g. in ALT_SCREEN) -> CSI 1;5H / CSI 1;5F.
        Key::Named(NamedKey::Home) if mods.ctrl && !mods.alt => {
            return Some(b"\x1b[1;5H".to_vec());
        }
        Key::Named(NamedKey::End) if mods.ctrl && !mods.alt => {
            return Some(b"\x1b[1;5F".to_vec());
        }
        // Shift+Tab -> backtab (`CSI Z`, e.g. Claude Code permission mode cycle).
        Key::Named(NamedKey::Tab) if mods.shift && !mods.ctrl && !mods.alt => {
            return Some(b"\x1b[Z".to_vec());
        }
        _ => {}
    }

    let bytes: Option<&[u8]> = match key {
        Key::Named(NamedKey::Enter) => Some(b"\r"),
        Key::Named(NamedKey::Backspace) => Some(b"\x7f"),
        Key::Named(NamedKey::Tab) => Some(b"\t"),
        Key::Named(NamedKey::Escape) => Some(b"\x1b"),
        Key::Named(NamedKey::ArrowUp) => Some(if app_cursor { b"\x1bOA" } else { b"\x1b[A" }),
        Key::Named(NamedKey::ArrowDown) => Some(if app_cursor { b"\x1bOB" } else { b"\x1b[B" }),
        Key::Named(NamedKey::ArrowRight) => {
            Some(if app_cursor { b"\x1bOC" } else { b"\x1b[C" })
        }
        Key::Named(NamedKey::ArrowLeft) => Some(if app_cursor { b"\x1bOD" } else { b"\x1b[D" }),
        Key::Named(NamedKey::Home) => Some(b"\x1b[H"),
        Key::Named(NamedKey::End) => Some(b"\x1b[F"),
        Key::Named(NamedKey::Delete) => Some(b"\x1b[3~"),
        Key::Named(NamedKey::PageUp) => Some(b"\x1b[5~"),
        Key::Named(NamedKey::PageDown) => Some(b"\x1b[6~"),
        Key::Named(NamedKey::F1) => Some(b"\x1bOP"),
        Key::Named(NamedKey::F2) => Some(b"\x1bOQ"),
        Key::Named(NamedKey::F3) => Some(b"\x1bOR"),
        Key::Named(NamedKey::F4) => Some(b"\x1bOS"),
        Key::Named(NamedKey::F5) => Some(b"\x1b[15~"),
        Key::Named(NamedKey::F6) => Some(b"\x1b[17~"),
        Key::Named(NamedKey::F7) => Some(b"\x1b[18~"),
        Key::Named(NamedKey::F8) => Some(b"\x1b[19~"),
        Key::Named(NamedKey::F9) => Some(b"\x1b[20~"),
        Key::Named(NamedKey::F10) => Some(b"\x1b[21~"),
        Key::Named(NamedKey::F11) => Some(b"\x1b[23~"),
        Key::Named(NamedKey::F12) => Some(b"\x1b[24~"),
        _ => None,
    };
    if let Some(bytes) = bytes {
        if mods.alt {
            let mut v = vec![0x1b];
            v.extend_from_slice(bytes);
            Some(v)
        } else {
            Some(bytes.to_vec())
        }
    } else if mods.ctrl {
        if let Key::Character(c) = key {
            if let Some(ch) = c.chars().next() {
                let u = ch.to_ascii_uppercase();
                if u.is_ascii_uppercase() {
                    let code = u as u8 - b'A' + 1;
                    return if mods.alt {
                        Some(vec![0x1b, code])
                    } else {
                        Some(vec![code])
                    };
                }
            }
        }
        None
    } else if let Some(text) = text {
        if mods.alt {
            let mut v = vec![0x1b];
            v.extend_from_slice(text.as_bytes());
            Some(v)
        } else {
            Some(text.as_bytes().to_vec())
        }
    } else {
        None
    }
}

#[cfg(test)]
fn terminal_grid_command(rect: Rect, rows: Vec<Vec<Cell>>, cursor: Option<Cursor>) -> Command {
    terminal_grid_command_scaled(
        rect,
        TERMINAL_CELL_WIDTH,
        TERMINAL_LINE_HEIGHT,
        rows,
        cursor,
    )
}

fn terminal_grid_command_scaled(
    rect: Rect,
    cell_w: f32,
    cell_h: f32,
    rows: Vec<Vec<Cell>>,
    cursor: Option<Cursor>,
) -> Command {
    Command::TermGrid {
        x: rect.x,
        y: rect.y,
        cell_w,
        cell_h,
        rows,
        cursor,
    }
}

fn changed_rects_scaled(
    rows: &[usize],
    r: Rect,
    w: u32,
    h: u32,
    dpi: f32,
    cell_h: f32,
) -> Vec<softbuffer::Rect> {
    changed_row_ranges(rows)
        .into_iter()
        .filter_map(|(start, end)| {
            let x = (r.x * dpi).floor().max(0.) as u32;
            let y = (r.y * dpi + start as f32 * cell_h * dpi).floor().max(0.) as u32;
            if x >= w || y >= h {
                return None;
            }
            Some(softbuffer::Rect {
                x,
                y,
                width: NonZeroU32::new(((r.w * dpi).ceil() as u32).min(w - x))?,
                height: NonZeroU32::new(
                    (((end - start) as f32 * cell_h * dpi).ceil() as u32).min(h - y),
                )?,
            })
        })
        .collect()
}

fn changed_row_ranges(rows: &[usize]) -> Vec<(usize, usize)> {
    let Some((&first, rest)) = rows.split_first() else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    let mut start = first;
    let mut end = first + 1;
    for &row in rest {
        if row == end {
            end += 1;
        } else {
            ranges.push((start, end));
            start = row;
            end = row + 1;
        }
    }
    ranges.push((start, end));
    ranges
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let monitors = window_bounds::collect_monitor_work_areas(el);
        let resolved = self
            .model
            .window_placement
            .as_ref()
            .map(|saved| window_bounds::resolve_window_placement(saved, &monitors));
        let initial_size = resolved
            .as_ref()
            .map(|r| LogicalSize::new(f64::from(r.logical_width), f64::from(r.logical_height)))
            .unwrap_or_else(|| {
                LogicalSize::new(
                    f64::from(window_bounds::DEFAULT_WINDOW_LOGICAL_WIDTH),
                    f64::from(window_bounds::DEFAULT_WINDOW_LOGICAL_HEIGHT),
                )
            });
        let mut attrs = Window::default_attributes()
            .with_title("Miny")
            .with_inner_size(initial_size)
            .with_resizable(true)
            .with_decorations(false);
        if let Ok(icon) = winit::window::Icon::from_rgba(
            ade_ui::logo::render_app_icon_rgba(32),
            32,
            32,
        ) {
            attrs = attrs.with_window_icon(Some(icon));
        }
        #[cfg(target_os = "windows")]
        {
            attrs = attrs.with_drag_and_drop(true);
            if let Ok(taskbar_icon) = winit::window::Icon::from_rgba(
                ade_ui::logo::render_app_icon_rgba(64),
                64,
                64,
            ) {
                attrs = attrs.with_taskbar_icon(Some(taskbar_icon));
            }
        }
        if let Some((x, y)) = resolved.as_ref().and_then(|r| r.position) {
            attrs = attrs.with_position(PhysicalPosition::new(x, y));
        }
        let Ok(window) = el.create_window(attrs) else {
            el.exit();
            return;
        };
        if let Some(r) = &resolved {
            if let Some((x, y)) = r.position {
                window.set_outer_position(PhysicalPosition::new(x, y));
            }
            if r.maximized {
                window.set_maximized(true);
            }
        }
        let win = Arc::new(window);
        let Ok(ctx) = Context::new(win.clone()) else {
            el.exit();
            return;
        };
        let Ok(surf) = Surface::new(&ctx, win.clone()) else {
            el.exit();
            return;
        };
        let dpi = win.scale_factor() as f32;
        let (cell_w, cell_h) = scaled_cell_metrics(self.model.settings.terminal_font_scale());
        let mut p = CpuPainter::new(
            win.inner_size().width,
            win.inner_size().height,
            dpi,
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."),
        );
        p.warm_up();
        self.painter = Some(p);
        let (cols, rows) = scaled_grid_capacity(
            ade_ui::terminal_rect_from_physical(
                win.inner_size().width,
                win.inner_size().height,
                dpi,
            ),
            cell_w,
            cell_h,
        );
        let _ = self.dispatch(
            AppEvent::ViewportResized {
                cols: cols as u16,
                rows: rows as u16,
                cell_width: (cell_w * dpi).round() as u16,
                cell_height: (cell_h * dpi).round() as u16,
            },
            el,
        );
        let restored_any = if self.model.settings.restore_sessions_on_startup
            && let Some(saved) = self.startup_state.take()
            && saved.clean_exit
            && !saved.sessions.is_empty()
        {
            let (started, failed) = self.model.restore_saved_sessions(&saved);
            if started == 0 && failed > 0 {
                self.model.manager.clear();
                self.model.views.clear();
                self.model.active_session = None;
                self.model.sync_ui();
            }
            started > 0
        } else {
            self.startup_state = None;
            false
        };
        let _ = restored_any;
        if let Some((title, body)) = self.startup_state_notice.take() {
            self.model.ui.toast = Some(Toast {
                title,
                body: Some(body),
                tone: ToastTone::Warning,
            });
        }
        if let Some(command) = std::env::var_os("MINY_STARTUP_INPUT") {
            self.key_started = Some(Instant::now());
            let mut bytes = command.to_string_lossy().as_bytes().to_vec();
            bytes.push(b'\r');
            self.model.write_active_input(&bytes);
        }
        self.context = Some(ctx);
        self.surface = Some(surf);
        self.window = Some(win);
        self.chrome_layout = None;
        self.poll_local_usage(el);
        if self.model.settings.agy_auto_refresh_on_startup
            && std::env::var_os("MINY_DISABLE_STARTUP_AGY").is_none()
        {
            self.trigger_agy_refresh();
        }
        if self.model.settings.claude_status_enabled
            && self.model.settings.claude_probe_without_message
            && std::env::var_os("MINY_DISABLE_STARTUP_CLAUDE_PROBE").is_none()
        {
            self.trigger_claude_probe(false);
        }
        let _ = self.dispatch(
            AppEvent::SetUpdateInstallable(updater::installed_dir().is_some()),
            el,
        );
        self.spawn_update_check();
        self.request_redraw(DamageKind::Chrome);
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: Wake) {
        match event {
            Wake::Terminal => {
                self.wake_pending.store(false, Ordering::Release);
                let now = Instant::now();
                if now.duration_since(self.last_wake) <= Duration::from_millis(100) {
                    self.wake_burst = self.wake_burst.saturating_add(1);
                } else {
                    self.wake_burst = 0;
                }
                self.last_wake = now;
                if self.wake_burst >= 3 {
                    self.stream_mode_until = now + Duration::from_secs(1);
                }
                let _ = self.dispatch(AppEvent::TerminalWake, el);
            }
            Wake::AgyUsage(result) => {
                match result {
                    Ok(agy) => {
                        self.auto_quota_failures = 0;
                        if let Some(snapshot) = self.usage_tracker.apply_agy_snapshot(Some(agy)) {
                            let _ = self.dispatch(AppEvent::UsageUpdated(Box::new(snapshot)), el);
                        }
                    }
                    Err(error) => {
                        self.auto_quota_failures = self.auto_quota_failures.saturating_add(1);
                        let _ = self.dispatch(AppEvent::UsageError(error.user_hint_tr()), el);
                    }
                }
            }
            Wake::ClaudeUsageProbe(result) => match result {
                Ok(summary) => {
                    self.auto_quota_failures = 0;
                    if let Some(snapshot) =
                        self.usage_tracker.apply_claude_quota_snapshot(Some(summary))
                    {
                        let _ = self.dispatch(AppEvent::UsageUpdated(Box::new(snapshot)), el);
                    } else {
                        self.model.ui.claude_quota_probing = false;
                        self.request_redraw(DamageKind::Chrome);
                    }
                }
                Err(error) => {
                    self.auto_quota_failures = self.auto_quota_failures.saturating_add(1);
                    let _ = self.dispatch(AppEvent::ClaudeProbeError(error.user_hint_tr()), el);
                }
            },
            Wake::FolderPicked(outcome) => {
                let _ = self.dispatch(AppEvent::FolderPicked(outcome), el);
            }
            Wake::UpdateCheck(result) => {
                if let Ok(Some(offer)) = result {
                    let _ = self.dispatch(AppEvent::UpdateAvailable(offer), el);
                }
            }
            Wake::UpdateStaged(result) => {
                let _ = self.dispatch(AppEvent::UpdateStaged(result), el);
            }
            Wake::Remote(remote::RemoteWake::Link(link)) => {
                self.model.remote_set_link(link);
                self.request_redraw(DamageKind::Chrome);
            }
            Wake::Remote(remote::RemoteWake::Message(message)) => {
                let reply = self.model.remote_handle_wire(&message.data, remote::now_ms());
                if let (Some(reply), true, Some(runtime)) =
                    (reply, message.wants_reply, &self.remote_runtime)
                {
                    runtime.reply(message.id, reply);
                }
                self.sync_remote_runtime();
                self.request_redraw(DamageKind::Chrome);
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.model.finish_drop_batch();
        let now = Instant::now();
        let _ = self.model.tick_finish_watch_if_due(now);
        if self.model.take_sound_request() {
            sound::play_finished();
        }
        self.sync_remote_runtime();
        let dt = now
            .saturating_duration_since(self.last_motion_tick)
            .as_secs_f32()
            .min(0.05);
        self.last_motion_tick = now;
        let pending = self.model.take_pending_motion_damage();
        if pending.any() {
            self.motion_damage.merge(pending);
            if pending.touches_terminal() {
                self.request_redraw(DamageKind::Chrome);
            } else {
                self.dirty = true;
            }
        }
        if self.model.is_animating() {
            let mdmg = self.model.advance_motion(dt);
            if mdmg.any() {
                self.motion_damage.merge(mdmg);
                if mdmg.touches_terminal() {
                    self.request_redraw(DamageKind::Chrome);
                } else {
                    // Regional chrome-only animation: do NOT set `full_damage`, so terminal never redraws!
                    self.dirty = true;
                }
            }
        }
        let window_visible = self.window.as_ref().is_some_and(|window| {
            !window.is_minimized().unwrap_or(false) && window.is_visible().unwrap_or(true)
        });
        let room_typed = self.model.tick_room(now, remote::now_ms());
        if self.model.tick_ministur_submit_if_due(now) || room_typed {
            self.request_redraw(DamageKind::Chrome);
        }
        if window_visible && self.model.tick_activity_timeout_if_due(now) {
            self.motion_damage.content = true;
            self.request_redraw(DamageKind::Chrome);
        }
        if window_visible
            && let Some(dirty_rect) = self.model.tick_mascot_if_due(now, self.chrome_layout.as_ref())
        {
            if let Some(narrow) = dirty_rect {
                // Narrow dirty rect only (~90x68 px) — NEVER full_damage during mascot roaming!
                self.motion_damage.push_dirty_rect(narrow);
                self.dirty = true;
            } else {
                self.motion_damage.content = true;
                self.dirty = true;
            }
        }
        let caret_blinking = window_visible
            && matches!(self.model.ui.content, ade_ui::MainContent::Ministur(_))
            && !self.model.is_animating();
        if caret_blinking {
            let on = ade_ui::primitives::caret_blink_on();
            if on != self.last_caret_on {
                self.last_caret_on = on;
                if let Some(layout) = self.chrome_layout.as_ref() {
                    self.motion_damage.push_dirty_rect(layout.input_box);
                    self.dirty = true;
                }
            }
        }
        let sampling_visible =
            should_sample_sessions(window_visible, self.model.has_live_processes());
        let sample_interval = self.model.preferred_sample_interval(now);
        if sampling_visible && now.duration_since(self.last_ram_sample) >= sample_interval {
            self.last_ram_sample = now;
            let _ = self.dispatch(AppEvent::SampleTick, el);
        }
        if window_visible && now.duration_since(self.last_usage_poll) >= USAGE_POLL_INTERVAL {
            self.poll_local_usage(el);
        }
        let auto_quota_every =
            AUTO_QUOTA_INTERVAL * (1u32 << self.auto_quota_failures.min(AUTO_QUOTA_MAX_BACKOFF_SHIFT));
        if window_visible && now.duration_since(self.last_auto_quota) >= auto_quota_every {
            self.last_auto_quota = now;
            if self.model.auto_refresh_agy_quota() {
                self.trigger_agy_refresh();
            }
            if self.model.auto_refresh_claude_quota() {
                self.trigger_claude_probe(true);
            }
        }
        let hidden_finish_poll = !window_visible && self.model.needs_hidden_finish_poll();
        if hidden_finish_poll
            && now.duration_since(self.last_usage_poll) >= HIDDEN_FINISH_POLL_INTERVAL
        {
            self.poll_local_usage(el);
            if self.model.take_sound_request() {
                sound::play_finished();
            }
        }
        let _ = self
            .state_saver
            .flush_if_due(self.model.state_revision, now, || {
                self.model.snapshot_persisted_state()
            });

        let mut next_background_due = if !window_visible {
            None
        } else {
            let usage_due = self.last_usage_poll + USAGE_POLL_INTERVAL;
            let mut due = if sampling_visible {
                let ram_due = self.last_ram_sample + sample_interval;
                ram_due.min(usage_due)
            } else {
                usage_due
            };
            due = due.min(self.last_auto_quota + auto_quota_every);
            if let Some(mascot_due) = self.model.mascot_next_due() {
                due = due.min(mascot_due);
            }
            if let Some(activity_due) = self.model.activity_timeout_next_due() {
                due = due.min(activity_due);
            }
            Some(due)
        };
        // A message on its way to an agent does not wait for the window to be shown.
        if let Some(submit_due) = self.model.submit_next_due() {
            next_background_due = Some(next_background_due.map_or(submit_due, |d| d.min(submit_due)));
        }
        if let Some(room_due) = self.model.room_next_due(now, remote::now_ms()) {
            next_background_due = Some(next_background_due.map_or(room_due, |d| d.min(room_due)));
        }
        if caret_blinking {
            let caret_due = now + ade_ui::primitives::caret_blink_next_change();
            next_background_due = Some(next_background_due.map_or(caret_due, |d| d.min(caret_due)));
        }
        if hidden_finish_poll {
            let poll_due = self.last_usage_poll + HIDDEN_FINISH_POLL_INTERVAL;
            next_background_due = Some(next_background_due.map_or(poll_due, |d| d.min(poll_due)));
        }
        if let Some(finish_due) = self.model.finish_watch_next_due() {
            next_background_due = Some(next_background_due.map_or(finish_due, |d| d.min(finish_due)));
        }
        if window_visible && self.model.is_animating() {
            let anim_due = now + Duration::from_millis(ANIMATION_FRAME_INTERVAL_MS);
            next_background_due = Some(next_background_due.map_or(anim_due, |d| d.min(anim_due)));
        }
        if let Some(save_due) = self
            .state_saver
            .next_flush_due(self.model.state_revision, now)
        {
            next_background_due = Some(next_background_due.map_or(save_due, |d| d.min(save_due)));
        }

        if self.dirty {
            let interval = if self.model.is_animating() {
                Duration::from_millis(ANIMATION_FRAME_INTERVAL_MS)
            } else {
                frame_interval(Instant::now(), self.stream_mode_until)
            };
            let due = self.last_draw_started + interval;
            if Instant::now() >= due {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
                self.dirty = false;
                if let Some(bg_due) = next_background_due {
                    el.set_control_flow(ControlFlow::WaitUntil(bg_due));
                } else {
                    el.set_control_flow(ControlFlow::Wait);
                }
            } else {
                let wake_at = next_background_due.map_or(due, |bg| due.min(bg));
                el.set_control_flow(ControlFlow::WaitUntil(wake_at));
            }
        } else if let Some(bg_due) = next_background_due {
            el.set_control_flow(ControlFlow::WaitUntil(bg_due));
        } else {
            el.set_control_flow(ControlFlow::Wait);
        }
    }

    #[allow(clippy::collapsible_if)]
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        match e {
            WindowEvent::CloseRequested => {
                let _ = self.dispatch(AppEvent::CloseRequested, el);
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::Moved(_) => {
                self.record_window_geometry(el);
            }
            WindowEvent::Resized(_) => {
                self.record_window_geometry(el);
                self.request_redraw(DamageKind::Chrome);
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                self.request_redraw(DamageKind::Chrome);
                let (cols, rows) = self.model.active_view_dims();
                self.model.ensure_active_size(cols, rows);
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::KeyboardInput { event, .. }
                if should_process_key_event(event.state, event.repeat) =>
            {
                self.key_started = Some(Instant::now());
                // A key press must never wait behind the slow streaming frame cadence.
                self.stream_mode_until = Instant::now();
                ade_ui::primitives::caret_blink_reset();
                self.last_caret_on = true;
                let effects = self.dispatch(
                    AppEvent::KeyPress {
                        key: map_winit_key(&event.logical_key),
                        text: event.text.as_deref().map(str::to_owned),
                        mods: map_winit_mods(self.mods),
                    },
                    el,
                );
                if effects.forward_terminal_key {
                    self.send_key(
                        &event.logical_key,
                        event.text.as_deref(),
                        map_winit_mods(self.mods),
                    );
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                // Only route mouse wheel to the terminal/Ministür when the pointer is inside
                // the central content viewport and no modal/overlay is open. Scrolling while
                // hovering over the sidebar, tab bar, or quota strip must NEVER accidentally
                // detach the terminal from live bottom output.
                let overlay_open = self.model.ui.picker.open
                    || self.model.ui.settings_panel.is_some()
                    || self.model.ui.remote_panel.is_some()
                    || self.model.ui.confirm.is_some()
                    || self.model.ui.context_menu.is_some()
                    || self.model.ui.mcp_panel.is_some()
                    || self.model.ui.agy_popover.is_some()
                    || self.model.ui.claude_popover.is_some()
                    || self.model.ui.codex_popover.is_some();
                if overlay_open {
                    return;
                }
                let dpi = self.window.as_ref().map_or(1.0_f32, |w| w.scale_factor() as f32);
                let l = self.chrome_layout.unwrap_or_else(|| {
                    WindowLayout::compute(
                        self.size.0 as f32 / dpi,
                        self.size.1 as f32 / dpi,
                        CODE_INPUT_HEIGHT,
                        None,
                    )
                    .with_dpi(dpi)
                });
                let lx = (self.last_pointer.0 / f64::from(dpi)) as f32;
                let ly = (self.last_pointer.1 / f64::from(dpi)) as f32;
                let in_content = lx >= l.content.x
                    && lx < l.content.x + l.content.w
                    && ly >= l.content.y
                    && ly < l.content.y + l.content.h;
                if !in_content {
                    return;
                }
                let mult = f64::from(self.model.settings.scroll_speed_multiplier());
                let (_cell_w, cell_h) =
                    scaled_cell_metrics(self.model.settings.terminal_font_scale());
                let (delta_lines, delta_px, raw_steps) = match delta {
                    MouseScrollDelta::LineDelta(_, y) => {
                        let y64 = f64::from(y);
                        ((y64 * 3.0 * mult) as f32, (y64 * 54.0 * mult) as f32, y64)
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        let logical_py = p.y / f64::from(dpi);
                        let lines = (logical_py / f64::from(cell_h)) * mult;
                        (lines as f32, (logical_py * mult) as f32, p.y / 24.0)
                    }
                };
                let discrete_steps = accumulate_wheel_steps(
                    &mut self.wheel_accum_y,
                    &mut self.last_wheel_at,
                    Instant::now(),
                    raw_steps,
                );
                let cell = self.model.mouse_cell;
                let _ = self.dispatch(
                    AppEvent::SmoothWheel {
                        delta_lines,
                        delta_px,
                        discrete_steps,
                        cell,
                    },
                    el,
                );
            }
            WindowEvent::CursorLeft { .. } => {
                let _ = self.dispatch(AppEvent::CursorLeft, el);
            }
            WindowEvent::HoveredFile(path) => {
                let _ = self.dispatch(AppEvent::FileHovered(path), el);
            }
            WindowEvent::HoveredFileCancelled => {
                let _ = self.dispatch(AppEvent::FileHoverCancelled, el);
            }
            WindowEvent::DroppedFile(path) => {
                let _ = self.dispatch(AppEvent::FileDropped(path), el);
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.last_pointer = (position.x, position.y);
                let dpi = self.window.as_ref().map_or(1., |w| w.scale_factor() as f32);
                let l = self.chrome_layout.unwrap_or_else(|| {
                    WindowLayout::compute(
                        self.size.0 as f32 / dpi,
                        self.size.1 as f32 / dpi,
                        CODE_INPUT_HEIGHT,
                        None,
                    )
                    .with_dpi(dpi)
                });
                let logical = (
                    (position.x / f64::from(dpi)) as f32,
                    (position.y / f64::from(dpi)) as f32,
                );
                if self.model.is_scrollbar_dragging() {
                    let _ = self.dispatch(
                        AppEvent::ScrollbarDrag {
                            pointer_y: logical.1,
                        },
                        el,
                    );
                    return;
                }
                let hits = ade_ui::hit_regions(&l, &self.model.ui);
                if self.model.is_tab_pressed() {
                    // Dragging a tab: swap it with a neighbour once the pointer passes that
                    // neighbour's middle, so wide and narrow tabs cannot flip back and forth.
                    if let Some(from) = self.model.dragged_tab_index() {
                        let count = self.model.ui.open_tabs.len();
                        let over = (0..count).find(|&j| {
                            j != from
                                && hits
                                    .rect_of(&ade_ui::HitTarget::Tab(j))
                                    .is_some_and(|r| {
                                        let mid = r.x + r.w / 2.0;
                                        if j > from {
                                            logical.0 >= mid && logical.0 <= r.x + r.w
                                        } else {
                                            logical.0 <= mid && logical.0 >= r.x
                                        }
                                    })
                        });
                        let _ = self.dispatch(
                            AppEvent::TabDragMove {
                                over: over.unwrap_or(from),
                                pointer_x: logical.0,
                            },
                            el,
                        );
                    }
                }
                let hit_target = hits.at(logical.0, logical.1);
                let hit_rect = hit_target.as_ref().and_then(|t| hits.rect_of(t));
                let _ = self.dispatch(
                    AppEvent::PointerHover {
                        target: hit_target,
                        rect: hit_rect,
                    },
                    el,
                );
                let (cols, rows) = self.model.active_view_dims();
                let (cell_w, cell_h) =
                    scaled_cell_metrics(self.model.settings.terminal_font_scale());
                let max_col = cols.saturating_sub(1) as usize;
                let max_row = rows.saturating_sub(1) as usize;
                let x = (((position.x as f32 / dpi - l.content.x - 10.) / cell_w)
                    .floor()
                    .max(0.) as usize)
                    .min(max_col);
                let y = (((position.y as f32 / dpi - l.content.y) / cell_h)
                    .floor()
                    .max(0.) as usize)
                    .min(max_row);
                let edge_margin = 18.0_f32;
                let top_edge = l.content.y + edge_margin;
                let bot_edge = l.content.y + l.content.h - edge_margin;
                let edge_lines_per_sec = if logical.1 < top_edge {
                    let over = (top_edge - logical.1).max(0.0);
                    (8.0 + over * 0.45).min(40.0)
                } else if logical.1 > bot_edge {
                    let over = (logical.1 - bot_edge).max(0.0);
                    -(8.0 + over * 0.45).min(40.0)
                } else {
                    0.0
                };
                let _ = self.dispatch(
                    AppEvent::TerminalDragEdge {
                        cell: (y, x),
                        edge_lines_per_sec,
                    },
                    el,
                );
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                if let (Some(layout), Some(window)) = (self.chrome_layout, self.window.as_ref()) {
                    let dpi = window.scale_factor() as f32;
                    let pointer = (
                        (self.last_pointer.0 / f64::from(dpi)) as f32,
                        (self.last_pointer.1 / f64::from(dpi)) as f32,
                    );
                    let hits = ade_ui::hit_regions(&layout, &self.model.ui);
                    if let Some(
                        ade_ui::HitTarget::SessionRow(id) | ade_ui::HitTarget::SessionRowMenu(id),
                    ) = hits.at(pointer.0, pointer.1)
                    {
                        let _ = self.dispatch(
                            AppEvent::RowRightClick {
                                session_id: id,
                                pointer_logical: pointer,
                            },
                            el,
                        );
                    }
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                if state == ElementState::Pressed {
                    if let (Some(layout), Some(window)) = (self.chrome_layout, self.window.as_ref())
                    {
                        let dpi = window.scale_factor() as f32;
                        let pointer = (
                            (self.last_pointer.0 / f64::from(dpi)) as f32,
                            (self.last_pointer.1 / f64::from(dpi)) as f32,
                        );
                        let hits = ade_ui::hit_regions(&layout, &self.model.ui);
                        if let Some(hit) = hits.at(pointer.0, pointer.1)
                            && hit != ade_ui::HitTarget::Terminal
                        {
                            let hit_rect = hits.rect_of(&hit);
                            let _ = self.dispatch(
                                AppEvent::PointerPress {
                                    target: Some(hit.clone()),
                                    rect: hit_rect,
                                },
                                el,
                            );
                            let _ = self.dispatch(
                                AppEvent::Hit {
                                    target: hit,
                                    pointer_logical: pointer,
                                },
                                el,
                            );
                            return;
                        }
                    }
                    let cell = self.model.mouse_cell;
                    let _ = self.dispatch(AppEvent::TerminalLeftPress { cell }, el);
                } else {
                    let _ = self.dispatch(AppEvent::TabDragEnd, el);
                    let _ = self.dispatch(
                        AppEvent::PointerPress {
                            target: None,
                            rect: None,
                        },
                        el,
                    );
                    let _ = self.dispatch(AppEvent::TerminalLeftRelease, el);
                }
            }
            _ => {}
        }
    }
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if !args.is_empty() {
        // GUI program: reconnect stdout / stderr to the launching terminal for CLI modes.
        console::attach_parent_console();
    }
    if args
        .first()
        .is_some_and(|arg| arg == "--version" || arg == "-V")
    {
        println!("Miny {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.first().is_some_and(|arg| arg == "--design-demo") {
        let theme = args
            .get(1)
            .and_then(|slug| ade_ui::theme::ColorTheme::ALL.into_iter().find(|t| t.slug() == slug))
            .unwrap_or_default();
        design_demo::run(theme);
        return;
    }
    if args.first().is_some_and(|arg| arg == "--measure-sessions") {
        let count = args
            .get(1)
            .and_then(|arg| arg.parse::<usize>().ok())
            .unwrap_or(1);
        let stream = args.get(2).is_some_and(|arg| arg == "--stream");
        if let Err(error) = run_headless_measurement(count.clamp(1, 6), stream) {
            eprintln!("measurement failed: {error}");
            std::process::exit(2);
        }
        return;
    }
    if args
        .first()
        .is_some_and(|arg| arg == "--measure-usage-idle")
    {
        let with_usage = !args.get(1).is_some_and(|arg| arg == "--baseline");
        if let Err(error) = run_headless_usage_measurement(with_usage) {
            eprintln!("usage measurement failed: {error}");
            std::process::exit(2);
        }
        return;
    }
    if args
        .first()
        .is_some_and(|arg| arg == "--measure-phase4c-idle")
    {
        let (with_phase4c, idle_secs) = parse_phase4c_measure_args(&args[1..]);
        if let Err(error) = run_headless_phase4c_measurement(with_phase4c, idle_secs) {
            eprintln!("phase4c measurement failed: {error}");
            std::process::exit(2);
        }
        return;
    }
    if args
        .first()
        .is_some_and(|arg| arg == "--measure-animation")
    {
        if let Err(error) = run_headless_animation_measurement() {
            eprintln!("animation measurement failed: {error}");
            std::process::exit(2);
        }
        return;
    }
    if args
        .first()
        .is_some_and(|arg| arg == "--measure-tab-switch")
    {
        let label = args.get(1).map(String::as_str).unwrap_or("current");
        if let Err(error) = run_headless_tab_switch_benchmark(label) {
            eprintln!("tab-switch benchmark failed: {error}");
            std::process::exit(2);
        }
        return;
    }
    if args
        .first()
        .is_some_and(|arg| arg == "--measure-scroll")
    {
        if let Err(error) = run_headless_scroll_benchmark() {
            eprintln!("scroll benchmark failed: {error}");
            std::process::exit(2);
        }
        return;
    }
    if args
        .first()
        .is_some_and(|arg| arg == "--measure-mascot-idle")
    {
        let mode = args.get(1).map(String::as_str).unwrap_or("sleeping");
        let idle_secs = args
            .get(2)
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(10)
            .clamp(1, 60);
        if let Err(error) = run_headless_mascot_idle_measurement(mode, idle_secs) {
            eprintln!("mascot idle measurement failed: {error}");
            std::process::exit(2);
        }
        return;
    }
    // Sweep any stale temporary Claude `--settings` and `--mcp-config` files left over from a prior crash,
    // plus pasted clipboard images older than 7 days in `%LOCALAPPDATA%\Miny\paste`.
    let _ = ade_sessions::SessionManager::cleanup_stale_temp_files();
    let _ = clipboard::cleanup_old_paste_files(
        &clipboard::default_paste_dir(),
        Duration::from_secs(clipboard::PASTE_RETENTION_SECS),
    );
    let state_path = default_state_path();
    let (startup_state, startup_state_notice) = match load_state(&state_path) {
        StateLoadOutcome::Loaded(s) => {
            let note = (!s.clean_exit).then(|| ("Miny beklenmedik şekilde kapanmış".into(), "Son oturumlarından devam edebilirsin.".into()));
            (Some(s), note)
        },
        StateLoadOutcome::Missing => (None, None),
        StateLoadOutcome::CorruptBackedUp { .. } => (
            None,
            Some((
                "Kayıtlı durum okunamadı".into(),
                "Bozuk state.json dosyası state.json.bad olarak yedeklendi; varsayılanlarla açıldı.".into(),
            )),
        ),
        StateLoadOutcome::UnsupportedVersionBackedUp { .. } => (
            None,
            Some((
                "Eski durum dosyası yoksayıldı".into(),
                "Uyumsuz sürüm state.json.bad olarak yedeklendi; varsayılanlarla açıldı.".into(),
            )),
        ),
    };
    let el = EventLoop::<Wake>::with_user_event()
        .build()
        .expect("event loop");
    let proxy = el.create_proxy();
    let wake_pending = Arc::new(AtomicBool::new(false));
    let wake = wake_callback(proxy.clone(), wake_pending.clone());
    let mut model = AppModel::new(wake);
    if let Some(ref saved) = startup_state {
        model.apply_persisted_state(saved);
    }
    model.clean_exit_previous = false;
    model.set_remote_enabled(model.settings.remote_enabled);
    let mut usage_tracker = LocalUsageTracker::from_defaults();
    if let Some(ref saved) = startup_state
        && let Some(ref cache) = saved.quota_cache
    {
        let (claude_q, agy_q) = usage_bridge::persisted_quota_cache_to_usage(cache);
        usage_tracker.seed_cached(claude_q, agy_q);
    }
    let _ = usage_tracker.set_claude_enabled(model.settings.claude_status_enabled);
    model.state_revision = model.state_revision.wrapping_add(1);
    let mut state_saver = StateSaver::new(state_path, DEFAULT_SAVE_DEBOUNCE, model.state_revision);
    // Persist the unclean marker at startup so forced termination is visible next launch.
    let _ = state_saver.flush_now(model.state_revision.wrapping_add(1), || {
        model.snapshot_persisted_state()
    });
    model.state_revision = model.state_revision.wrapping_add(1);
    let mut a = App {
        proxy,
        wake_pending,
        agy_refresh_in_flight: Arc::new(AtomicBool::new(false)),
        claude_probe_in_flight: Arc::new(AtomicBool::new(false)),
        remote_runtime: None,
        last_auto_quota: Instant::now(),
        auto_quota_failures: 0,
        folder_dialog_in_flight: Arc::new(AtomicBool::new(false)),
        folder_picker: Arc::new(folder_picker::Win32FolderPicker),
        #[cfg(windows)]
        clipboard: Arc::new(clipboard::Win32ClipboardProvider),
        #[cfg(not(windows))]
        clipboard: Arc::new(NoopClipboardProvider),
        usage_tracker,
        state_saver,
        startup_state,
        startup_state_notice,
        model,
        window: None,
        context: None,
        surface: None,
        painter: None,
        mods: ModifiersState::empty(),
        dirty: false,
        full_damage: true,
        terminal_dirty: true,
        header_damage: false,
        motion_damage: MotionDamage::default(),
        last_motion_tick: Instant::now(),
        last_draw: Instant::now(),
        last_draw_started: Instant::now(),
        size: (0, 0),
        dpi: 0.0,
        key_started: None,
        chrome_layout: None,
        last_pointer: (0.0, 0.0),
        wheel_accum_y: 0.0,
        last_wheel_at: Instant::now(),
        screenshot_saved: false,
        last_wake: Instant::now(),
        wake_burst: 0,
        stream_mode_until: Instant::now(),
        last_caret_on: true,
        last_ram_sample: Instant::now(),
        last_usage_poll: Instant::now(),
        frame_count: 0,
    };
    el.run_app(&mut a).unwrap();
}

fn run_headless_tab_switch_benchmark(label: &str) -> Result<(), String> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let logical_w = 1919u32;
    let logical_h = 1078u32;

    for dpi in [1.0_f32, 2.0_f32] {
        let phys_w = ((logical_w as f32) * dpi).round() as u32;
        let phys_h = ((logical_h as f32) * dpi).round() as u32;
        let mut painter = CpuPainter::new(phys_w, phys_h, dpi, root.clone());
        painter.warm_up();
        let mut softbuf = vec![0u32; (phys_w as usize) * (phys_h as usize)];

        let mut model = AppModel::new(Arc::new(|| {}));
        model.motion.reduced_motion = false;
        let mut ui = ade_ui::sample::ui_state_code();
        ui.view_mode = ade_ui::sample::ViewMode::Code;
        ui.content = ade_ui::MainContent::ExternalTerminal { input_bar: None };
        model.ui = ui;

        let layout = ade_ui::compute_main_layout_with_dpi(
            &mut painter,
            &model.ui,
            logical_w as f32,
            logical_h as f32,
            dpi,
        );
        let (cell_w, cell_h) = scaled_cell_metrics(model.settings.terminal_font_scale());
        let (cols, rows) = scaled_grid_capacity(layout.content, cell_w, cell_h);

        // Populate a realistic full terminal grid (~198x45 = ~8,900 cells)
        let theme = model.active_theme();
        let make_grid = |seed: u8, t: &Theme| -> Vec<Vec<Cell>> {
            (0..rows)
                .map(|r| {
                    (0..cols)
                        .map(|c| {
                            let ch = char::from(b'a' + ((r + c + usize::from(seed)) % 26) as u8);
                            Cell {
                                ch,
                                fg: if (r + c) % 7 == 0 {
                                    t.colors.accent_nane
                                } else {
                                    t.colors.text_govde
                                },
                                bg: None,
                                bold: r % 11 == 0,
                                italic: false,
                                underline: false,
                                inverse: false,
                            }
                        })
                        .collect()
                })
                .collect()
        };

        model.sync_motion_layout(&layout);
        for _ in 0..80 {
            let _ = model.advance_motion(0.016);
        }

        // Initial settled render
        {
            let grid0 = make_grid(0, &theme);
            let mut dl = DisplayList::default();
            render_main_with_terminal(
                &mut dl,
                &mut painter,
                &theme,
                &model.ui,
                logical_w as f32,
                logical_h as f32,
                dpi,
                |dl, _, r| {
                    dl.push(Command::PushClip(r));
                    dl.push(terminal_grid_command_scaled(
                        terminal_grid_rect(r),
                        cell_w,
                        cell_h,
                        grid0.clone(),
                        None,
                    ));
                    dl.push(Command::PopClip);
                },
            );
            painter.render(&dl, &Damage::full(logical_w as f32, logical_h as f32));
        }

        // --- Optional Legacy/Before baseline comparison (same grid & window) ---
        if label.eq_ignore_ascii_case("compare") {
            model.ui.active_session = Some("s-ses-odagi".into());
            model.sync_motion_layout(&layout);
            let grid_legacy = make_grid(1, &theme);
            let mut legacy_ms = Vec::new();
            let mut legacy_px = 0u64;
            for _ in 0..12 {
                let t0 = Instant::now();
                let mut dl = DisplayList::default();
                let cloned = grid_legacy.clone();
                render_main_with_terminal(
                    &mut dl,
                    &mut painter,
                    &theme,
                    &model.ui,
                    logical_w as f32,
                    logical_h as f32,
                    dpi,
                    |dl, _, r| {
                        dl.push(Command::PushClip(r));
                        dl.push(terminal_grid_command_scaled(
                            terminal_grid_rect(r),
                            cell_w,
                            cell_h,
                            cloned,
                            None,
                        ));
                        dl.push(Command::PopClip);
                    },
                );
                let mut dmg = Damage::default();
                let mut srects = Vec::new();
                for lr in [layout.sidebar, layout.tab_bar, layout.session_header] {
                    dmg.add(lr);
                    if let Some(sr) = logical_to_softbuffer_rect(lr, phys_w, phys_h, dpi) {
                        srects.push(sr);
                    }
                }
                painter.render(&dl, &dmg);
                legacy_px += copy_rgba_to_xrgb_rects(
                    painter.pixels().data(),
                    &mut softbuf,
                    phys_w,
                    phys_h,
                    &srects,
                );
                legacy_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            let l_avg = legacy_ms.iter().sum::<f64>() / (legacy_ms.len() as f64);
            let l_max = legacy_ms.iter().copied().fold(0.0_f64, f64::max);
            let l_fps = (1000.0 / l_avg).min(999.0);
            println!(
                "BENCH label=before_legacy dpi={dpi:.1} scenario=tab_switch phys={phys_w}x{phys_h} grid={cols}x{rows} anim_frames={} avg_ms={l_avg:.2} max_ms={l_max:.2} fps={l_fps:.1} avg_copied_px={}",
                legacy_ms.len(),
                legacy_px / (legacy_ms.len() as u64)
            );
            // Reset back to first tab and settle before running optimized path
            model.ui.active_session = Some("s-tasklist".into());
            model.sync_motion_layout(&layout);
            for _ in 0..80 {
                let _ = model.advance_motion(0.016);
            }
        }

        // --- Scenario A: Tab switch (Frame 0 full switch + Frames 1..N optimized narrow animation) ---
        model.ui.active_session = Some("s-ses-odagi".into());
        model.sync_motion_layout(&layout);
        let grid1 = make_grid(1, &theme);
        let mut frame_ms = Vec::new();
        let mut anim_frame_ms = Vec::new();
        let mut anim_pixels_sum = 0u64;

        for step in 0..40 {
            let is_first = step == 0;
            let mdmg = if is_first {
                MotionDamage::default()
            } else if model.is_animating() {
                model.advance_motion(0.016)
            } else {
                break;
            };
            let full = is_first || mdmg.touches_terminal();
            let t_start = Instant::now();
            let mut mrects = if full {
                Vec::new()
            } else {
                collect_motion_damage_rects(mdmg, &layout)
            };
            if !full && mdmg.overlay {
                mrects.extend(active_overlay_damage_rects(&mut painter, &layout, &model.ui));
            }
            let need_terminal = full || mrects.iter().any(|r| rects_overlap(*r, layout.content));
            let mut dl = DisplayList::default();
            if need_terminal {
                let cloned_grid = grid1.clone();
                render_main_regions(
                    &mut dl,
                    &mut painter,
                    &theme,
                    &model.ui,
                    logical_w as f32,
                    logical_h as f32,
                    dpi,
                    if full { &[] } else { &mrects },
                    |dl, _, r| {
                        dl.push(Command::PushClip(r));
                        dl.push(terminal_grid_command_scaled(
                            terminal_grid_rect(r),
                            cell_w,
                            cell_h,
                            cloned_grid,
                            None,
                        ));
                        dl.push(Command::PopClip);
                    },
                );
            } else {
                render_main_regions(
                    &mut dl,
                    &mut painter,
                    &theme,
                    &model.ui,
                    logical_w as f32,
                    logical_h as f32,
                    dpi,
                    &mrects,
                    |_, _, _| {},
                );
            }
            let mut dmg = Damage::default();
            let rects = if full {
                dmg.add(Rect::new(0.0, 0.0, logical_w as f32, logical_h as f32));
                vec![softbuffer::Rect {
                    x: 0,
                    y: 0,
                    width: NonZeroU32::new(phys_w).unwrap(),
                    height: NonZeroU32::new(phys_h).unwrap(),
                }]
            } else {
                let mut srects = Vec::new();
                for mr in &mrects {
                    dmg.add(*mr);
                    if let Some(sr) = logical_to_softbuffer_rect(*mr, phys_w, phys_h, dpi) {
                        srects.push(sr);
                    }
                }
                srects
            };
            painter.render(&dl, &dmg);
            let copied = copy_rgba_to_xrgb_rects(
                painter.pixels().data(),
                &mut softbuf,
                phys_w,
                phys_h,
                &rects,
            );
            let ms = t_start.elapsed().as_secs_f64() * 1000.0;
            frame_ms.push(ms);
            if !is_first {
                anim_frame_ms.push(ms);
                anim_pixels_sum += copied;
            }
        }

        let avg_anim = if anim_frame_ms.is_empty() {
            0.0
        } else {
            anim_frame_ms.iter().sum::<f64>() / (anim_frame_ms.len() as f64)
        };
        let max_anim = anim_frame_ms.iter().copied().fold(0.0_f64, f64::max);
        let avg_px = if anim_frame_ms.is_empty() {
            0
        } else {
            anim_pixels_sum / (anim_frame_ms.len() as u64)
        };
        let fps = if avg_anim > 0.0 {
            (1000.0 / avg_anim).min(999.0)
        } else {
            999.0
        };
        println!(
            "TAB_BENCH[{label}] scenario=tab_switch dpi={dpi:.0}x size={phys_w}x{phys_h} grid={cols}x{rows} frame0_ms={:.2} anim_frames={} avg_anim_ms={avg_anim:.2} max_anim_ms={max_anim:.2} est_fps={fps:.1} avg_copied_px={avg_px}",
            frame_ms.first().copied().unwrap_or(0.0),
            anim_frame_ms.len(),
        );

        // --- Scenario B: Modal overlay open (Settings panel + constant scrim + narrow card spring) ---
        model.ui.settings_panel = Some(ade_ui::SettingsPanelData {
            view_mode: ade_ui::sample::ViewMode::Code,
            color_theme: ade_ui::ColorTheme::Nane,
            ram_threshold_label: "1.5 GB".into(),
            can_decrease_ram: true,
            can_increase_ram: true,
            restore_sessions: true,
            font_scale_pct: 100,
            can_decrease_font: true,
            can_increase_font: true,
            claude_status_enabled: true,
            claude_probe_without_message: true,
            agy_auto_refresh: true,
            quota_display_mode: ade_ui::QuotaDisplayMode::Used,
            ministur_mascots: false,
            scroll_speed_label: "1×".into(),
            can_decrease_scroll_speed: true,
            can_increase_scroll_speed: true,
            tools_installed: [true; 3],
            finish_sound: true,
            remote_enabled: false,
            remote_status: String::new(),
            remote_action: String::new(),
        });
        model.sync_motion_layout(&layout);
        let mut modal_ms = Vec::new();
        let mut modal_px = 0u64;
        for step in 0..35 {
            let is_first = step == 0;
            let mdmg = if is_first {
                MotionDamage::default()
            } else if model.is_animating() {
                model.advance_motion(0.016)
            } else {
                break;
            };
            let full = is_first || mdmg.touches_terminal();
            let t_start = Instant::now();
            let mut mrects = if full {
                Vec::new()
            } else {
                collect_motion_damage_rects(mdmg, &layout)
            };
            if !full && mdmg.overlay {
                mrects.extend(active_overlay_damage_rects(&mut painter, &layout, &model.ui));
            }
            let need_terminal = full || mrects.iter().any(|r| rects_overlap(*r, layout.content));
            let mut dl = DisplayList::default();
            if need_terminal {
                let cloned_grid = grid1.clone();
                render_main_regions(
                    &mut dl,
                    &mut painter,
                    &theme,
                    &model.ui,
                    logical_w as f32,
                    logical_h as f32,
                    dpi,
                    if full { &[] } else { &mrects },
                    |dl, _, r| {
                        dl.push(Command::PushClip(r));
                        dl.push(terminal_grid_command_scaled(
                            terminal_grid_rect(r),
                            cell_w,
                            cell_h,
                            cloned_grid,
                            None,
                        ));
                        dl.push(Command::PopClip);
                    },
                );
            } else {
                render_main_regions(
                    &mut dl,
                    &mut painter,
                    &theme,
                    &model.ui,
                    logical_w as f32,
                    logical_h as f32,
                    dpi,
                    &mrects,
                    |_, _, _| {},
                );
            }
            let mut dmg = Damage::default();
            let rects = if full {
                dmg.add(Rect::new(0.0, 0.0, logical_w as f32, logical_h as f32));
                vec![softbuffer::Rect {
                    x: 0,
                    y: 0,
                    width: NonZeroU32::new(phys_w).unwrap(),
                    height: NonZeroU32::new(phys_h).unwrap(),
                }]
            } else {
                let mut srects = Vec::new();
                for mr in &mrects {
                    dmg.add(*mr);
                    if let Some(sr) = logical_to_softbuffer_rect(*mr, phys_w, phys_h, dpi) {
                        srects.push(sr);
                    }
                }
                srects
            };
            painter.render(&dl, &dmg);
            let copied = copy_rgba_to_xrgb_rects(
                painter.pixels().data(),
                &mut softbuf,
                phys_w,
                phys_h,
                &rects,
            );
            let ms = t_start.elapsed().as_secs_f64() * 1000.0;
            if !is_first {
                modal_ms.push(ms);
                modal_px += copied;
            }
        }
        let m_avg = if modal_ms.is_empty() { 0.0 } else { modal_ms.iter().sum::<f64>() / modal_ms.len() as f64 };
        let m_px = if modal_ms.is_empty() { 0 } else { modal_px / modal_ms.len() as u64 };
        let m_fps = if m_avg > 0.0 { (1000.0 / m_avg).min(999.0) } else { 999.0 };
        println!(
            "TAB_BENCH[{label}] scenario=modal_open dpi={dpi:.0}x size={phys_w}x{phys_h} anim_frames={} avg_anim_ms={m_avg:.2} est_fps={m_fps:.1} avg_copied_px={m_px}",
            modal_ms.len(),
        );

        // --- Scenario C: Theme switch (Nane -> Beyaz: single-frame snap, 0 extra stall frames) ---
        model.ui.settings_panel = None;
        model.ui.color_theme = ade_ui::ColorTheme::Beyaz;
        model.motion.set_color_theme(ade_ui::ColorTheme::Beyaz);
        let mut theme_extra_frames = 0u32;
        while model.is_animating() && theme_extra_frames < 20 {
            let _ = model.advance_motion(0.016);
            theme_extra_frames += 1;
        }
        println!(
            "TAB_BENCH[{label}] scenario=theme_switch dpi={dpi:.0}x extra_crossfade_frames={theme_extra_frames}"
        );
    }
    Ok(())
}

fn run_headless_scroll_benchmark() -> Result<(), String> {
    use ade_term::alacritty_terminal::{grid::Scroll, vte::ansi::Processor};

    let logical_w = 1919.0_f32;
    let logical_h = 1078.0_f32;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let theme = Theme::dark();

    for dpi in [1.0_f32, 2.0_f32] {
        let phys_w = (logical_w * dpi).round() as u32;
        let phys_h = (logical_h * dpi).round() as u32;
        let mut painter = CpuPainter::new(phys_w, phys_h, dpi, root.clone());
        painter.warm_up();

        let mut model = AppModel::new(Arc::new(|| {}));
        model.ui.sessions = ade_ui::sample::ui_state_code().sessions;
        model.ui.open_tabs = ade_ui::sample::ui_state_code().open_tabs;
        model.ui.active_session = model.ui.open_tabs.first().cloned();
        model.ui.content = ade_ui::MainContent::ExternalTerminal { input_bar: None };
        let layout =
            ade_ui::compute_main_layout_with_dpi(&mut painter, &model.ui, logical_w, logical_h, dpi);
        model.sync_motion_layout(&layout);

        let (cell_w, cell_h) = scaled_cell_metrics(1.0);
        let (cols, rows) = scaled_grid_capacity(layout.content, cell_w, cell_h);

        // Spawn a real lightweight ConPTY session with 10,000-line scrollback and feed 10,000 styled lines.
        let session = ade_term::Session::spawn(
            ade_term::SpawnOptions {
                program: "cmd.exe".into(),
                args: vec!["/K".into(), "prompt $G".into()],
                cwd: None,
                cols: cols as u16,
                lines: rows as u16,
                cell_width: (cell_w * dpi).round() as u16,
                cell_height: (cell_h * dpi).round() as u16,
                scrollback: 10_000,
            },
            Arc::new(|| {}),
        )
        .map_err(|e| format!("scroll bench spawn failed: {e}"))?;

        {
            let mut term = session.term.lock();
            let mut proc: Processor = Processor::new();
            for i in 0..10_050usize {
                let line = format!(
                    "\x1b[32m+{i:05}\x1b[0m  fn scroll_bench_{i}(x: usize) -> usize {{ \x1b[36mx.wrapping_mul(31) ^ 0x5a5a\x1b[0m }}\r\n"
                );
                proc.advance(&mut *term, line.as_bytes());
            }
        }
        let history = session.term.lock().grid().history_size();
        let mut view = TerminalView::new(
            ade_sessions::SessionId(1),
            cols as u16,
            rows as u16,
        );
        view.user_scrolled_up = true;

        // Initial settled full frame
        let mut softbuf = vec![0u32; (phys_w as usize) * (phys_h as usize)];
        {
            let (grid, cursor, _, _, hist) = terminal_grid_for_session(&session, &mut view, &theme);
            model.ui.terminal_scroll_offset = view.scroll;
            model.ui.terminal_scroll_history = hist;
            model.ui.terminal_scroll_visible = rows;
            let cursor_opt = (cursor.0 < rows && cursor.1 < cols).then_some(Cursor {
                row: cursor.0,
                col: cursor.1,
                color: theme.colors.accent_nane,
            });
            let mut dl = DisplayList::default();
            render_main_with_terminal(&mut dl, &mut painter, &theme, &model.ui, logical_w, logical_h, dpi, |dl, _, r| {
                dl.push(Command::PushClip(r));
                dl.push(terminal_grid_command_scaled(terminal_grid_rect(r), cell_w, cell_h, grid, cursor_opt));
                dl.push(Command::PopClip);
            });
            painter.render(&dl, &Damage::full(logical_w, logical_h));
        }

        // Measure 60 continuous scroll frames sweeping across the 10k-line scrollback buffer!
        let content_only = [layout.content];
        let mut frame_ms = Vec::with_capacity(60);
        for step in 0..60usize {
            let t0 = Instant::now();
            {
                let mut term = session.term.lock();
                if step < 40 {
                    term.scroll_display(Scroll::Delta(120));
                } else {
                    term.scroll_display(Scroll::Delta(-200));
                }
            }
            let (grid, cursor, _, _, hist) = terminal_grid_for_session(&session, &mut view, &theme);
            model.ui.terminal_scroll_offset = view.scroll;
            model.ui.terminal_scroll_history = hist;
            model.ui.terminal_scroll_visible = rows;
            let cursor_opt = (cursor.0 < rows && cursor.1 < cols).then_some(Cursor {
                row: cursor.0,
                col: cursor.1,
                color: theme.colors.accent_nane,
            });
            let cursor_pos = cursor_opt.map_or((usize::MAX, usize::MAX), |c| (c.row, c.col));
            let hashes = hash_terminal_rows(&grid, cursor_pos);
            let changed: Vec<usize> = (0..hashes.len())
                .filter(|&i| view.hashes.get(i) != Some(&hashes[i]))
                .collect();
            view.hashes = hashes;

            let mut dl = DisplayList::default();
            render_main_regions(
                &mut dl,
                &mut painter,
                &theme,
                &model.ui,
                logical_w,
                logical_h,
                dpi,
                &content_only,
                |dl, _, r| {
                    dl.push(Command::PushClip(r));
                    dl.push(terminal_grid_command_scaled(terminal_grid_rect(r), cell_w, cell_h, grid, cursor_opt));
                    dl.push(Command::PopClip);
                },
            );
            let mut dmg = Damage::default();
            for (start, end) in changed_row_ranges(&changed) {
                dmg.add(Rect::new(
                    layout.content.x,
                    layout.content.y + start as f32 * cell_h,
                    layout.content.w,
                    (end - start) as f32 * cell_h,
                ));
            }
            dmg.add(Rect::new(
                layout.content.x + layout.content.w - ade_ui::SCROLLBAR_HIT_W,
                layout.content.y,
                ade_ui::SCROLLBAR_HIT_W,
                layout.content.h,
            ));
            painter.render(&dl, &dmg);
            let mut rects = changed_rects_scaled(&changed, layout.content, phys_w, phys_h, dpi, cell_h);
            if let Some(sb) = logical_to_softbuffer_rect(
                Rect::new(
                    layout.content.x + layout.content.w - ade_ui::SCROLLBAR_HIT_W,
                    layout.content.y,
                    ade_ui::SCROLLBAR_HIT_W,
                    layout.content.h,
                ),
                phys_w,
                phys_h,
                dpi,
            ) {
                rects.push(sb);
            }
            let _ = copy_rgba_to_xrgb_rects(painter.pixels().data(), &mut softbuf, phys_w, phys_h, &rects);
            frame_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        drop(session);
        let avg = frame_ms.iter().sum::<f64>() / (frame_ms.len() as f64);
        let max = frame_ms.iter().copied().fold(0.0_f64, f64::max);
        let mut sorted = frame_ms.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let p95 = sorted[((sorted.len() as f64 * 0.95) as usize).min(sorted.len() - 1)];
        let fps = if avg > 0.0 { (1000.0 / avg).min(999.0) } else { 999.0 };
        println!(
            "SCROLL_BENCH dpi={dpi:.0}x size={phys_w}x{phys_h} grid={cols}x{rows} history={history} frames={} avg_ms={avg:.2} p95_ms={p95:.2} max_ms={max:.2} est_fps={fps:.1}",
            frame_ms.len()
        );
    }
    Ok(())
}

fn run_headless_mascot_idle_measurement(mode: &str, idle_secs: u64) -> Result<(), String> {
    let mascots_on = !mode.eq_ignore_ascii_case("off") && mode != "0" && !mode.eq_ignore_ascii_case("false");
    let roaming_mode = mode.eq_ignore_ascii_case("roaming") || mode.eq_ignore_ascii_case("walk");
    let sleeping_mode = mode.eq_ignore_ascii_case("sleeping") || mode.eq_ignore_ascii_case("sleep") || mode.eq_ignore_ascii_case("on");

    let mut model = AppModel::new(Arc::new(|| {}));
    model.motion.reduced_motion = false;
    model.settings.view_mode = ade_state::PersistedViewMode::Ministur;
    model.settings.ministur_mascots = mascots_on;
    model.ui.view_mode = ade_ui::sample::ViewMode::Ministur;
    let mut data = ade_ui::sample::ministur_main();
    data.blocks
        .retain(|b| !matches!(b, ade_ui::sample::MinisturBlock::Thinking(_)));
    data.mascot_agent = mascots_on.then_some(ade_ui::AgentKind::Claude);
    data.mascot_mood = ade_ui::MascotMood::Idle;
    model.ui.content = ade_ui::MainContent::Ministur(data);

    if mascots_on && sleeping_mode {
        model.mascot_walker.enter_sleep();
    } else if mascots_on && roaming_mode {
        model.mascot_walker.start_stroll();
    }
    model.ui.motion.mascot_pose = model.mascot_walker.pose();

    let mut painter = CpuPainter::new(
        1600,
        960,
        1.0,
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."),
    );
    painter.warm_up();
    let theme = model.active_theme();
    let layout = ade_ui::compute_main_layout_with_dpi(&mut painter, &model.ui, 1600.0, 960.0, 1.0);
    // Settle initial UI springs before measuring steady-state idle CPU/RAM.
    model.sync_motion_layout(&layout);
    for _ in 0..80 {
        let _ = model.advance_motion(0.016);
    }

    // Render initial settled frame
    let mut dl = DisplayList::default();
    let _ = render_main_with_terminal(&mut dl, &mut painter, &theme, &model.ui, 1600.0, 960.0, 1.0, |_, _, _| {});
    painter.render(&dl, &Damage::full(1600.0, 960.0));

    let pid = ade_sessions::current_process_id();
    let start_ram = ade_sessions::private_usage_process(pid).unwrap_or(0);
    let cpu_start = current_process_cpu_time_ms().unwrap_or(0.0);
    let started = Instant::now();
    let deadline = started + Duration::from_secs(idle_secs);
    let mut frames = 0u64;
    let mut dirty_area_sum = 0.0_f64;
    let full_area = 1600.0_f64 * 960.0_f64;

    // Seed schedule
    let _ = model.tick_mascot_if_due(started, Some(&layout));

    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        if let Some(dirty_opt) = model.tick_mascot_if_due(now, Some(&layout)) {
            let dirty_slice = dirty_opt.map(|r| [r]);
            let mut fdl = DisplayList::default();
            let _ = render_main_regions(
                &mut fdl,
                &mut painter,
                &theme,
                &model.ui,
                1600.0,
                960.0,
                1.0,
                dirty_slice.as_ref().map_or(&[][..], |s| &s[..]),
                |_, _, _| {},
            );
            let mut dmg = Damage::default();
            if let Some(narrow) = dirty_opt {
                dmg.add(narrow);
                dirty_area_sum += f64::from(narrow.w.max(0.0) * narrow.h.max(0.0));
            } else {
                dmg.add(layout.content);
                dirty_area_sum += f64::from(layout.content.w * layout.content.h);
            }
            painter.render(&fdl, &dmg);
            frames += 1;
        }
        let next_wake = model.mascot_next_due().unwrap_or(deadline).min(deadline);
        let sleep_dur = next_wake.saturating_duration_since(Instant::now());
        if sleep_dur > Duration::ZERO {
            std::thread::sleep(sleep_dur);
        }
    }

    let elapsed_ms = started.elapsed().as_millis();
    let cpu_ms = (current_process_cpu_time_ms().unwrap_or(cpu_start) - cpu_start).max(0.0);
    let cpu_pct = if elapsed_ms > 0 {
        (cpu_ms / (elapsed_ms as f64)) * 100.0
    } else {
        0.0
    };
    let avg_dirty_pct = if frames > 0 {
        (dirty_area_sum / (frames as f64) / full_area) * 100.0
    } else {
        0.0
    };
    let end_ram = ade_sessions::private_usage_process(pid).unwrap_or(0);
    println!(
        "DONE mode=mascot_idle variant={mode} idle_secs={idle_secs} elapsed_ms={elapsed_ms} frames={frames} cpu_ms={cpu_ms:.2} cpu_1core_pct={cpu_pct:.3} avg_dirty_screen_pct={avg_dirty_pct:.2} animating={} private_bytes_start={start_ram} private_bytes_end={end_ram}",
        model.is_animating(),
    );
    Ok(())
}

const DEFAULT_PHASE4C_IDLE_SECS: u64 = 10;

fn parse_phase4c_measure_args(rest: &[String]) -> (bool, u64) {
    let mut with_phase4c = true;
    let mut idle_secs = DEFAULT_PHASE4C_IDLE_SECS;
    let mut idx = 0;
    while idx < rest.len() {
        let arg = rest[idx].as_str();
        if arg == "--baseline" {
            with_phase4c = false;
        } else if let Some(val) = arg.strip_prefix("--seconds=") {
            if let Ok(parsed) = val.parse::<u64>() {
                idle_secs = parsed.clamp(1, 120);
            }
        } else if arg == "--seconds" {
            if let Some(next) = rest.get(idx + 1).and_then(|s| s.parse::<u64>().ok()) {
                idle_secs = next.clamp(1, 120);
                idx += 1;
            }
        } else if let Ok(parsed) = arg.parse::<u64>() {
            idle_secs = parsed.clamp(1, 120);
        }
        idx += 1;
    }
    (with_phase4c, idle_secs)
}

#[cfg(windows)]
fn current_process_cpu_time_ms() -> Option<f64> {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessTimes(
            handle: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }

    let mut creation = FileTime::default();
    let mut exit = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    let to_u64 = |ft: FileTime| (u64::from(ft.high) << 32) | u64::from(ft.low);
    let total_100ns = to_u64(kernel).saturating_add(to_u64(user));
    Some(total_100ns as f64 / 10_000.0)
}

#[cfg(not(windows))]
fn current_process_cpu_time_ms() -> Option<f64> {
    None
}

fn run_headless_phase4c_measurement(with_phase4c: bool, idle_secs: u64) -> Result<(), String> {
    let mut model = AppModel::new(Arc::new(|| {}));
    let mut state_saver = with_phase4c.then(|| {
        let path = default_state_path();
        if let StateLoadOutcome::Loaded(saved) = load_state(&path) {
            model.apply_persisted_state(&saved);
        }
        StateSaver::new(path, DEFAULT_SAVE_DEBOUNCE, model.state_revision)
    });
    let mut burst_writes = 0u64;
    if let Some(saver) = state_saver.as_mut() {
        // Simulate 5 rapid setting changes within 100ms, then wait for debounce + idle.
        for _ in 0..5 {
            let _ = model.reduce(AppEvent::Hit {
                target: ade_ui::HitTarget::SettingsToggleAgyAutoRefresh,
                pointer_logical: (0.0, 0.0),
            });
            let _ = saver.flush_if_due(model.state_revision, Instant::now(), || {
                model.snapshot_persisted_state()
            });
        }
        std::thread::sleep(DEFAULT_SAVE_DEBOUNCE + Duration::from_millis(50));
        let _ = saver.flush_if_due(model.state_revision, Instant::now(), || {
            model.snapshot_persisted_state()
        });
        burst_writes = saver.write_count();
    }
    let before_ram =
        ade_sessions::private_usage_process(ade_sessions::current_process_id()).unwrap_or(0);
    let cpu_before = current_process_cpu_time_ms().unwrap_or(0.0);
    println!(
        "READY mode={} idle_secs={idle_secs} private_bytes_start={before_ram} burst_writes={burst_writes}",
        if with_phase4c { "phase4c" } else { "baseline" }
    );
    std::io::Write::flush(&mut std::io::stdout()).map_err(|e| e.to_string())?;
    // Pure idle window (default 10s): check state_saver once per second -> MUST produce 0 idle writes.
    let idle_start_writes = state_saver.as_ref().map_or(0, StateSaver::write_count);
    for _ in 0..idle_secs {
        std::thread::sleep(Duration::from_secs(1));
        if let Some(saver) = state_saver.as_mut() {
            let _ = saver.flush_if_due(model.state_revision, Instant::now(), || {
                model.snapshot_persisted_state()
            });
        }
    }
    let idle_writes = state_saver
        .as_ref()
        .map_or(0, StateSaver::write_count)
        .saturating_sub(idle_start_writes);
    let after_ram =
        ade_sessions::private_usage_process(ade_sessions::current_process_id()).unwrap_or(0);
    let cpu_after = current_process_cpu_time_ms().unwrap_or(cpu_before);
    let cpu_delta = (cpu_after - cpu_before).max(0.0);
    println!(
        "DONE mode={} idle_secs={idle_secs} private_bytes_end={after_ram} burst_writes={burst_writes} idle_writes={idle_writes} cpu_delta_ms={cpu_delta:.2} total_cpu_ms={cpu_after:.2}",
        if with_phase4c { "phase4c" } else { "baseline" }
    );
    Ok(())
}

fn run_headless_usage_measurement(with_usage: bool) -> Result<(), String> {
    let mut model = AppModel::new(Arc::new(|| {}));
    let mut tracker = with_usage.then(LocalUsageTracker::from_defaults);
    if let Some(t) = tracker.as_mut()
        && let Some(snap) = t.poll_local()
    {
        let _ = model.reduce(AppEvent::UsageUpdated(Box::new(snap)));
    }
    let idle_secs = USAGE_POLL_INTERVAL.as_secs();
    let before_ram =
        ade_sessions::private_usage_process(ade_sessions::current_process_id()).unwrap_or(0);
    let cpu_before = current_process_cpu_time_ms().unwrap_or(0.0);
    println!(
        "READY mode={} idle_secs={idle_secs} private_bytes_start={before_ram}",
        if with_usage { "usage" } else { "baseline" }
    );
    std::io::Write::flush(&mut std::io::stdout()).map_err(|e| e.to_string())?;
    // Simulate a 10-second idle visible window: at most one mtime check at t=10s.
    std::thread::sleep(USAGE_POLL_INTERVAL);
    let mut chrome_damages = 0usize;
    if let Some(t) = tracker.as_mut()
        && let Some(snap) = t.poll_local()
        && model.reduce(AppEvent::UsageUpdated(Box::new(snap))).damage == DamageKind::Chrome
    {
        chrome_damages += 1;
    }
    let after_ram =
        ade_sessions::private_usage_process(ade_sessions::current_process_id()).unwrap_or(0);
    let cpu_after = current_process_cpu_time_ms().unwrap_or(cpu_before);
    let cpu_delta = (cpu_after - cpu_before).max(0.0);
    println!(
        "DONE mode={} idle_secs={idle_secs} private_bytes_end={after_ram} chrome_damages={chrome_damages} cpu_delta_ms={cpu_delta:.2} total_cpu_ms={cpu_after:.2}",
        if with_usage { "usage" } else { "baseline" }
    );
    Ok(())
}

fn run_headless_measurement(count: usize, stream: bool) -> Result<(), String> {
    let mut manager = SessionManager::default();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let config = TerminalConfig {
        cols: 120,
        lines: 30,
        scrollback: 10_000,
        ..Default::default()
    };
    for _ in 0..count {
        let (program, args) = if stream {
            (
                "cmd.exe",
                vec![
                    "/C".into(),
                    "for /L %i in (1,1,4) do (echo passive-%i & ping -n 2 127.0.0.1 >NUL)".into(),
                ],
            )
        } else {
            (
                "cmd.exe",
                vec!["/C".into(), "ping -n 15 127.0.0.1 >NUL".into()],
            )
        };
        manager.spawn_fake_with_config(ProcessAgent::Shell, &cwd, program, args, config)?;
    }
    manager.set_active_visibility(None);
    println!("READY sessions={count} stream={stream}");
    std::io::Write::flush(&mut std::io::stdout()).map_err(|error| error.to_string())?;
    std::thread::sleep(if stream {
        Duration::from_secs(5)
    } else {
        Duration::from_secs(10)
    });
    let wakes: usize = manager
        .sessions()
        .iter()
        .filter_map(|s| s.terminal())
        .map(ade_term::Session::wake_count)
        .sum();
    manager.terminate_all();
    println!(
        "DONE sessions={count} stream={stream} ui_wakes={wakes} frames=uygulanamaz (başsız; renderer yok)"
    );
    Ok(())
}

fn collect_motion_damage_rects(mdmg: MotionDamage, layout: &WindowLayout) -> Vec<Rect> {
    let mut out = Vec::new();
    for &r in mdmg.dirty_rects() {
        out.push(r);
    }
    if mdmg.tab_bar {
        out.push(layout.tab_bar);
    }
    if mdmg.sidebar {
        out.push(layout.sidebar);
    }
    if mdmg.session_header {
        out.push(layout.session_header);
    }
    if mdmg.quota_strip {
        out.push(layout.quota_strip);
    }
    if mdmg.banner
        && let Some(b) = layout.banner
    {
        out.push(b);
    }
    if mdmg.content {
        out.push(layout.content);
    }
    out
}

fn logical_to_softbuffer_rect(r: Rect, w: u32, h: u32, dpi: f32) -> Option<softbuffer::Rect> {
    let left = (r.x * dpi).floor().max(0.0) as u32;
    let top = (r.y * dpi).floor().max(0.0) as u32;
    let right = ((r.x + r.w) * dpi).ceil().max(0.0).min(w as f32) as u32;
    let bottom = ((r.y + r.h) * dpi).ceil().max(0.0).min(h as f32) as u32;
    if right <= left || bottom <= top {
        return None;
    }
    Some(softbuffer::Rect {
        x: left,
        y: top,
        width: NonZeroU32::new(right - left)?,
        height: NonZeroU32::new(bottom - top)?,
    })
}

fn run_headless_animation_measurement() -> Result<(), String> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let w = 1600u32;
    let h = 960u32;
    let mut painter = CpuPainter::new(w, h, 1.0, root);
    painter.warm_up();
    let theme = Theme::dark();

    let mut ui = ade_ui::sample::ui_state_code();
    let layout = ade_ui::compute_main_layout(&mut painter, &ui, w as f32, h as f32);
    let mut ctrl = ade_ui::UiMotionController::new(false);
    ctrl.sync_targets(&ui);
    ctrl.set_active_tab_rect(ade_ui::tabs::active_tab_rect(layout.tab_bar, &ui));
    ctrl.set_selected_row_y(ade_ui::sidebar::active_sidebar_row_y(layout.sidebar, &ui));
    // Settle completely before 10-second idle measurement
    for _ in 0..80 {
        ctrl.advance(0.016);
    }
    assert!(!ctrl.is_animating(), "controller must be idle before idle window");

    // 1. 10-second idle measurement (zero animations -> 0 frames, ~0 CPU)
    let idle_cpu_start = current_process_cpu_time_ms().unwrap_or(0.0);
    let mut idle_frames = 0u32;
    for _ in 0..10 {
        std::thread::sleep(Duration::from_secs(1));
        if ctrl.is_animating() {
            idle_frames += 1;
        }
    }
    let idle_cpu_end = current_process_cpu_time_ms().unwrap_or(idle_cpu_start);
    let idle_cpu_delta = (idle_cpu_end - idle_cpu_start).max(0.0);

    // 2. Active chrome-only animation burst (tab switch + view toggle + window hover + row hover)
    ui.active_session = Some("s-ses-odagi".into());
    ui.view_mode = ade_ui::sample::ViewMode::Ministur;
    ctrl.sync_targets(&ui);
    ctrl.set_active_tab_rect(ade_ui::tabs::active_tab_rect(layout.tab_bar, &ui));
    ctrl.set_selected_row_y(ade_ui::sidebar::active_sidebar_row_y(layout.sidebar, &ui));
    ctrl.set_window_hover(Some(2));
    ctrl.set_row_hover(Some("s-ses-odagi".into()));

    let anim_wall_start = Instant::now();
    let anim_cpu_start = current_process_cpu_time_ms().unwrap_or(0.0);
    let mut anim_frames = 0u32;
    let mut terminal_repaints = 0u32;
    let mut regional_rects_total = 0usize;
    let dt = ANIMATION_FRAME_INTERVAL_MS as f32 / 1000.0;
    while ctrl.is_animating() && anim_frames < 120 {
        let mdmg = ctrl.advance(dt);
        ctrl.apply_to_ui(&mut ui);
        if mdmg.any() {
            if mdmg.touches_terminal() {
                terminal_repaints += 1;
            }
            let rects = collect_motion_damage_rects(mdmg, &layout);
            regional_rects_total += rects.len();
            let mut dl = DisplayList::default();
            let _ = render_main_with_terminal(
                &mut dl,
                &mut painter,
                &theme,
                &ui,
                w as f32,
                h as f32,
                1.0,
                |_, _, _| {},
            );
            let mut dmg = Damage::default();
            for r in rects {
                dmg.add(r);
            }
            painter.render(&dl, &dmg);
            anim_frames += 1;
        }
    }
    let anim_wall_ms = anim_wall_start.elapsed().as_secs_f64() * 1000.0;
    let anim_cpu_end = current_process_cpu_time_ms().unwrap_or(anim_cpu_start);
    let anim_cpu_delta = (anim_cpu_end - anim_cpu_start).max(0.0);
    let avg_frame_ms = if anim_frames > 0 {
        anim_wall_ms / f64::from(anim_frames)
    } else {
        0.0
    };

    println!(
        "ANIM_MEASURE idle_secs=10 idle_frames={idle_frames} idle_cpu_ms={idle_cpu_delta:.2} anim_frames={anim_frames} settled={} terminal_repaints={terminal_repaints} regional_rects={regional_rects_total} wall_ms={anim_wall_ms:.2} avg_frame_ms={avg_frame_ms:.2} anim_cpu_ms={anim_cpu_delta:.2}",
        !ctrl.is_animating()
    );
    Ok(())
}

fn display_row(point_line: i32, display_offset: usize, rows: usize) -> Option<usize> {
    let row = point_line.saturating_add(display_offset.min(i32::MAX as usize) as i32);
    (row >= 0 && (row as usize) < rows).then_some(row as usize)
}

fn frame_interval(now: Instant, stream_mode_until: Instant) -> Duration {
    if now < stream_mode_until {
        Duration::from_millis(60)
    } else {
        Duration::from_millis(16)
    }
}

#[cfg(test)]
use clipboard::{decode_clipboard_text, encode_clipboard_text};

#[cfg(not(windows))]
struct NoopClipboardProvider;

#[cfg(not(windows))]
impl clipboard::ClipboardProvider for NoopClipboardProvider {
    fn read(&self) -> clipboard::ClipboardContent {
        clipboard::ClipboardContent::Empty
    }
    fn write_text(&self, _text: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use ade_term::{Session, SpawnOptions};
    use ade_ui::terminal_grid_capacity;
    use model::{SearchAction, mouse_buffer_cell, mouse_button_bytes, search_action, wheel_bytes};
    static PTY_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn minimized_window_is_never_drawn() {
        let size = |w, h| winit::dpi::PhysicalSize::new(w, h);
        // What Windows reports for a minimized borderless window.
        assert_eq!(drawable_size(size(160, 28), true), None);
        assert_eq!(drawable_size(size(0, 0), false), None);
        assert_eq!(drawable_size(size(1280, 800), false), Some(size(1280, 800)));
    }

    #[test]
    fn terminal_grid_becomes_display_list_command_and_resizes() {
        let term = ade_ui::terminal_rect(1280.0, 800.0, 1.0);
        let (cols, rows) = terminal_grid_capacity(term);
        assert!(cols > 50 && rows > 10);
        let command = terminal_grid_command(
            terminal_grid_rect(term),
            vec![vec![Cell {
                ch: 'x',
                fg: Rgba::rgb(255, 255, 255),
                bg: None,
                bold: false,
                italic: false,
                underline: false,
                inverse: false,
            }]],
            None,
        );
        assert!(matches!(command, Command::TermGrid { .. }));
        let resized = ade_ui::terminal_rect(1024.0, 700.0, 1.25);
        let (cols2, rows2) = terminal_grid_capacity(resized);
        assert!(cols2 < cols && rows2 < rows);
    }

    #[test]
    fn scrolled_display_maps_all_200_line_fixture_rows_without_gaps() {
        let rows = 24;
        let offset = 5;
        let mut display = vec![None; rows];
        for point_line in -(offset as i32)..-(offset as i32) + rows as i32 {
            let row = display_row(point_line, offset, rows).unwrap();
            display[row] = Some(format!("history-{}", 200 + point_line + offset as i32));
        }
        assert!(display.iter().all(Option::is_some));
        assert_eq!(display[0].as_deref(), Some("history-200"));
        assert_eq!(display[23].as_deref(), Some("history-223"));
    }

    #[test]
    fn terminal_modes_encode_app_cursor_mouse_wheel_and_bracketed_text() {
        use ade_term::alacritty_terminal::term::TermMode;
        assert_eq!(wheel_bytes(1, TermMode::APP_CURSOR, (0, 0)), b"\x1bOA");
        assert_eq!(wheel_bytes(-1, TermMode::empty(), (0, 0)), b"\x1b[B");
        assert_eq!(
            wheel_bytes(
                1,
                TermMode::ALT_SCREEN | TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE,
                (2, 4)
            ),
            b"\x1b[<64;5;3M"
        );
        assert_eq!(
            mouse_button_bytes(
                0,
                true,
                TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE,
                (2, 4),
            ),
            b"\x1b[<0;5;3M"
        );
        assert_eq!(
            decode_clipboard_text(&encode_clipboard_text("ğüşiöç İı")),
            Some("ğüşiöç İı".into())
        );
    }

    #[test]
    fn mouse_selection_uses_scrollback_buffer_line_coordinates() {
        assert_eq!(mouse_buffer_cell((0, 4), 5), (-5, 4));
        assert_eq!(mouse_buffer_cell((23, 4), 5), (18, 4));
    }

    #[test]
    fn consecutive_terminal_damage_rows_are_coalesced() {
        assert_eq!(
            changed_row_ranges(&[1, 2, 3, 7, 9, 10]),
            [(1, 4), (7, 8), (9, 11)]
        );
        assert!(changed_row_ranges(&[]).is_empty());
    }

    #[test]
    fn terminal_output_bursts_use_the_lower_cpu_frame_interval() {
        let now = Instant::now();
        assert_eq!(
            frame_interval(now, now + Duration::from_secs(1)),
            Duration::from_millis(60)
        );
        assert_eq!(frame_interval(now, now), Duration::from_millis(16));
    }

    #[test]
    fn search_filter_does_not_disable_visible_session_sampling() {
        assert!(should_sample_sessions(true, true));
        assert!(!should_sample_sessions(false, true));
        assert!(!should_sample_sessions(true, false));
    }

    #[test]
    fn damage_kinds_request_the_expected_redraw_scope() {
        let mut dirty = false;
        let mut full = false;
        apply_damage(DamageKind::None, &mut dirty, &mut full);
        assert!(!dirty && !full);
        apply_damage(DamageKind::Terminal, &mut dirty, &mut full);
        assert!(dirty && !full);
        dirty = false;
        apply_damage(DamageKind::Header, &mut dirty, &mut full);
        assert!(dirty && !full);
        dirty = false;
        apply_damage(DamageKind::Chrome, &mut dirty, &mut full);
        assert!(dirty && full);
    }

    #[test]
    fn phase4c_measure_args_default_to_10s_and_support_baseline_and_custom_duration() {
        assert_eq!(parse_phase4c_measure_args(&[]), (true, 10));
        assert_eq!(
            parse_phase4c_measure_args(&["--baseline".into()]),
            (false, 10)
        );
        assert_eq!(
            parse_phase4c_measure_args(&["--seconds".into(), "15".into()]),
            (true, 15)
        );
        assert_eq!(
            parse_phase4c_measure_args(&["--baseline".into(), "--seconds=20".into()]),
            (false, 20)
        );
        assert_eq!(
            parse_phase4c_measure_args(&["0".into()]),
            (true, 1),
            "duration clamps to at least 1s"
        );
        assert_eq!(
            parse_phase4c_measure_args(&["999".into()]),
            (true, 120),
            "duration clamps to at most 120s"
        );
    }

    #[test]
    fn search_enter_escape_backspace_and_space_are_handled() {
        assert_eq!(search_action(&AppKey::Enter), SearchAction::Enter);
        assert_eq!(search_action(&AppKey::Escape), SearchAction::Escape);
        assert_eq!(search_action(&AppKey::Backspace), SearchAction::Backspace);
        assert_eq!(search_action(&AppKey::Space), SearchAction::Space);
        assert_eq!(search_action(&AppKey::Char("a".into())), SearchAction::Text);
    }

    #[test]
    fn empty_active_view_is_a_supported_draw_state() {
        let mut model = AppModel::new(Arc::new(|| {}));
        let mut painter = CpuPainter::new(
            640,
            400,
            1.0,
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."),
        );

        // Case 1: completely empty model (0 sessions).
        let (dl, grid, cursor, dims) = build_model_frame(&mut model, &mut painter, 640, 400, 1.0);
        assert!(
            !dl.commands.is_empty(),
            "chrome must still produce draw commands"
        );
        assert!(grid.is_empty());
        assert_eq!(cursor, (usize::MAX, usize::MAX));
        assert_eq!(dims, (0, 0));
        let mut dmg = Damage::default();
        dmg.add(Rect::new(0.0, 0.0, 640.0, 400.0));
        painter.render(&dl, &dmg);

        // Case 2: NotFound session present, then its tab closed so active_session == None.
        model.reduce(AppEvent::SpawnNamed {
            agent: ProcessAgent::Agy,
            cwd: PathBuf::from("."),
            name: "miny-missing-draw-test".into(),
            env_var: "MINY_DRAW_TEST_MISSING".into(),
        });
        model.reduce(AppEvent::Hit {
            target: ade_ui::HitTarget::TabClose(0),
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(model.active_session, None);
        let (dl2, grid2, cursor2, dims2) =
            build_model_frame(&mut model, &mut painter, 640, 400, 1.0);
        assert!(!dl2.commands.is_empty());
        assert!(grid2.is_empty());
        assert_eq!(cursor2, (usize::MAX, usize::MAX));
        assert_eq!(dims2, (0, 0));
        painter.render(&dl2, &dmg);
    }

    #[test]
    fn terminal_view_damage_state_is_per_session() {
        let _guard = PTY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        let cwd = PathBuf::from(".");
        model.default_cols = 20;
        model.default_rows = 4;
        for marker in ["VIEW_ONE_ONLY", "VIEW_TWO_ONLY"] {
            model.reduce(AppEvent::SpawnCustom {
                agent: ProcessAgent::Shell,
                cwd: cwd.clone(),
                program: "cmd.exe".into(),
                args: vec!["/C".into(), format!("echo {marker}")],
            });
        }
        let ids: Vec<_> = model.manager.sessions().iter().map(|s| s.info.id).collect();
        assert_eq!(ids.len(), 2);
        model.views.get_mut(&ids[0]).unwrap().hashes = vec![11];
        model.views.get_mut(&ids[1]).unwrap().hashes = vec![22];
        for (id, marker) in ids.iter().zip(["VIEW_ONE_ONLY", "VIEW_TWO_ONLY"]) {
            let mut found = false;
            for _ in 0..100 {
                let text = model
                    .manager
                    .session(*id)
                    .unwrap()
                    .terminal()
                    .unwrap()
                    .term
                    .lock()
                    .renderable_content()
                    .display_iter
                    .map(|cell| cell.c)
                    .collect::<String>();
                if text.contains(marker) {
                    found = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(found, "fake session output was not received: {marker}");
        }
        model.views.get_mut(&ids[1]).unwrap().hashes[0] = 33;
        let term1 = model.manager.session(ids[1]).unwrap().terminal().unwrap();
        let (active_grid, _, _, _, _) =
            terminal_grid_for_session(term1, model.views.get_mut(&ids[1]).unwrap(), &Theme::dark());
        let active_text = active_grid
            .iter()
            .flatten()
            .map(|cell| cell.ch)
            .collect::<String>();
        assert!(active_text.contains("VIEW_TWO_ONLY"));
        assert!(!active_text.contains("VIEW_ONE_ONLY"));
        assert_eq!(model.views.get(&ids[0]).unwrap().hashes, [11]);
        assert_eq!(model.views.get(&ids[1]).unwrap().hashes, [33]);
    }

    #[cfg(windows)]
    #[test]
    fn adjacent_conpty_sessions_start_and_exit_independently() {
        let _guard = PTY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let spawn = || {
            Session::spawn(
                SpawnOptions {
                    program: "cmd.exe".into(),
                    args: vec!["/C".into(), "ping -n 2 127.0.0.1 >NUL".into()],
                    ..Default::default()
                },
                Arc::new(|| {}),
            )
            .expect("ConPTY spawn")
        };
        let first = spawn();
        let second = spawn();
        assert_ne!(first.process_id(), second.process_id());
        for session in [&first, &second] {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !session.has_exited() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(session.has_exited(), "ConPTY child timed out");
        }
    }

    #[test]
    fn conpty_fake_output_reaches_term_grid() {
        let _guard = PTY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let session = Session::spawn(
            SpawnOptions {
                program: "cmd.exe".into(),
                args: vec!["/C".into(), "echo FAZ3_PTY_TEST".into()],
                cols: 80,
                lines: 24,
                scrollback: 100,
                ..Default::default()
            },
            wake,
        )
        .expect("ConPTY spawn");
        let mut found = false;
        for _ in 0..100 {
            {
                let term = session.term.lock();
                let content = term.renderable_content();
                let text = content.display_iter.map(|c| c.c).collect::<String>();
                if text.contains("FAZ3_PTY_TEST") {
                    found = true;
                }
            }
            if found {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(found, "ConPTY did not expose the fake command output");
    }

    /// Manual memory probe (read-only, own process): private-byte cost of terminal history.
    /// `cargo test -p ade-app scrollback_memory_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn scrollback_memory_probe() {
        let _guard = PTY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let pid = std::process::id();
        // One configuration per process (`MINY_PROBE_COLS`, `MINY_PROBE_CAP`): the allocator reuses
        // freed memory, so several runs in one process distort each other.
        let env_num = |key: &str, default: usize| -> usize {
            std::env::var(key)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        };
        let configs = [(env_num("MINY_PROBE_COLS", 120) as u16, env_num("MINY_PROBE_CAP", 10_000))];
        for (cols, cap) in configs {
            let before = ade_sessions::private_usage_process(pid).unwrap_or(0);
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
            let session = Session::spawn(
                SpawnOptions {
                    program: "cmd.exe".into(),
                    args: vec![
                        "/C".into(),
                        "@for /L %i in (1,1,12000) do @echo LINE_%i_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                    ],
                    cols,
                    lines: 40,
                    scrollback: cap,
                    ..Default::default()
                },
                wake,
            )
            .expect("ConPTY spawn");
            let mut last = 0;
            for _ in 0..600 {
                let h = session.term.lock().grid().history_size();
                if h >= cap.saturating_sub(10) || (h == last && h > 0 && last + 1_000 > cap) {
                    break;
                }
                last = h;
                std::thread::sleep(Duration::from_millis(50));
            }
            let history = session.term.lock().grid().history_size();
            std::thread::sleep(Duration::from_millis(300));
            let after = ade_sessions::private_usage_process(pid).unwrap_or(0);
            let delta = after.saturating_sub(before);
            println!(
                "cols={cols} cap={cap}: history={history} lines, private +{:.1} MB ({:.0} bytes/line)",
                delta as f64 / 1_048_576.0,
                delta as f64 / history.max(1) as f64
            );
            drop(session);
        }
    }

    #[test]
    fn conpty_scrollback_displays_all_view_rows_after_200_lines() {
        let _guard = PTY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        use ade_term::alacritty_terminal::grid::Scroll;
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let session = Session::spawn(
            SpawnOptions {
                program: "cmd.exe".into(),
                args: vec![
                    "/C".into(),
                    "@for /L %i in (1,1,200) do @echo HISTORY_%i".into(),
                ],
                cols: 80,
                lines: 24,
                scrollback: 300,
                ..Default::default()
            },
            wake,
        )
        .expect("ConPTY spawn");
        let mut complete = false;
        for _ in 0..400 {
            if session.term.lock().grid().history_size() >= 170 {
                complete = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(complete, "fake command did not produce terminal output");
        let mut term = session.term.lock();
        term.scroll_display(Scroll::Delta(5));
        let content = term.renderable_content();
        let offset = content.display_offset;
        let mut rows = vec![String::new(); 24];
        for item in content.display_iter {
            if let Some(row) = display_row(item.point.line.0, offset, rows.len())
                && item.cell.c != '\0'
            {
                rows[row].push(item.cell.c);
            }
        }
        assert!(
            rows.iter().filter(|row| !row.trim().is_empty()).count() >= 23,
            "blank viewport row after scroll: {rows:?}"
        );
        assert!(rows.iter().any(|row| row.contains("HISTORY_")));
    }

    #[cfg(windows)]
    struct EnvGuard {
        key: String,
        prev: Option<std::ffi::OsString>,
    }

    #[cfg(windows)]
    impl EnvGuard {
        fn set(key: &str, val: &std::ffi::OsStr) -> Self {
            let prev = std::env::var_os(key);
            unsafe {
                std::env::set_var(key, val);
            }
            Self {
                key: key.to_owned(),
                prev,
            }
        }
    }

    #[cfg(windows)]
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe {
                if let Some(prev) = &self.prev {
                    std::env::set_var(&self.key, prev);
                } else {
                    std::env::remove_var(&self.key);
                }
            }
        }
    }

    #[cfg(windows)]
    fn wait_for_descendants(root_pid: u32, timeout: Duration) -> Vec<u32> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let desc = ade_sessions::descendant_pids(root_pid);
            if !desc.is_empty() {
                return desc;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Vec::new()
    }

    #[cfg(windows)]
    fn wait_all_exited(pids: &[u32], timeout: Duration) -> Vec<u32> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let alive: Vec<u32> = pids
                .iter()
                .copied()
                .filter(|&pid| ade_sessions::process_is_running(pid))
                .collect();
            if alive.is_empty() {
                return Vec::new();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        pids.iter()
            .copied()
            .filter(|&pid| ade_sessions::process_is_running(pid))
            .collect()
    }

    #[cfg(windows)]
    #[test]
    fn headless_e2e_session_lifecycle_via_app_model() {
        use ade_sessions::{
            SessionState, current_process_id, descendant_pids, direct_children_named,
            process_is_running,
        };
        use ade_ui::{AgentKind, HitTarget, SessionStatus};
        use std::collections::HashSet;

        let _guard = PTY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());

        let temp_dir = std::env::temp_dir().join(format!(
            "miny-e2e-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        std::fs::create_dir_all(&temp_dir).expect("create e2e temp dir");
        let fake_picker_cmd = temp_dir.join("fake_picker_shell.cmd");
        let fake_recovered_cmd = temp_dir.join("fake_recovered_agent.cmd");
        std::fs::write(
            &fake_picker_cmd,
            "@echo off\r\nping -n 30 127.0.0.1 >NUL\r\n",
        )
        .expect("write fake picker script");
        std::fs::write(
            &fake_recovered_cmd,
            "@echo off\r\nping -n 30 127.0.0.1 >NUL\r\n",
        )
        .expect("write fake recovered script");

        let _shell_env = EnvGuard::set("MINY_SHELL", fake_picker_cmd.as_os_str());
        let missing_bin = temp_dir.join("does_not_exist_agent.exe");
        let _missing_env = EnvGuard::set("MINY_E2E_FAKE_AGENT_BIN", missing_bin.as_os_str());

        let baseline_conhosts: HashSet<u32> =
            direct_children_named(current_process_id(), "conhost.exe")
                .into_iter()
                .collect();

        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::ViewportResized {
            cols: 100,
            rows: 30,
            cell_width: 8,
            cell_height: 16,
        });

        // 1. Start session from picker (NewSession -> PickerAgent(Shell) -> folder -> PickerStart).
        let eff = model.reduce(AppEvent::Hit {
            target: HitTarget::NewSession,
            pointer_logical: (10.0, 10.0),
        });
        assert_eq!(eff.damage, DamageKind::Chrome);
        assert!(model.ui.picker.open);

        model.reduce(AppEvent::Hit {
            target: HitTarget::PickerAgent(AgentKind::Shell.index()),
            pointer_logical: (10.0, 10.0),
        });
        assert_eq!(model.ui.picker.agent, AgentKind::Shell);
        model.ui.picker.folder_text = temp_dir.to_string_lossy().into_owned();

        let eff = model.reduce(AppEvent::Hit {
            target: HitTarget::PickerStart,
            pointer_logical: (10.0, 10.0),
        });
        assert_eq!(eff.damage, DamageKind::Chrome);
        assert!(!model.ui.picker.open);
        assert_eq!(model.manager.sessions().len(), 1);
        let s1 = model.manager.sessions()[0].info.id;
        assert_eq!(model.active_session, Some(s1));
        assert_eq!(
            model.manager.session(s1).unwrap().info.state,
            SessionState::Running
        );
        let pid1 = model
            .manager
            .session(s1)
            .unwrap()
            .root_pid()
            .expect("s1 root pid");
        assert!(process_is_running(pid1), "s1 root process must be alive");
        let s1_descendants = wait_for_descendants(pid1, Duration::from_secs(5));
        assert!(
            !s1_descendants.is_empty(),
            "s1 grandchild ping.exe must spawn"
        );
        let s1_conhosts: Vec<u32> = direct_children_named(current_process_id(), "conhost.exe")
            .into_iter()
            .filter(|pid| !baseline_conhosts.contains(pid))
            .collect();
        assert!(!s1_conhosts.is_empty(), "s1 conhost.exe must be observed");

        // 2. Close tab -> ClosedTab, process & grandchild stay alive, active_session = None, no key forward.
        // The tab X now ends the session, so the hidden-tab state is built directly.
        model.manager.close_tab(s1);
        model.active_session = None;
        model.sync_ui();
        assert_eq!(
            model.manager.session(s1).unwrap().info.state,
            SessionState::ClosedTab
        );
        assert!(!model.manager.session(s1).unwrap().info.tab_open);
        assert_eq!(model.active_session, None);
        assert_eq!(model.ui.active_session, None);
        assert!(model.ui.open_tabs.is_empty());
        assert!(process_is_running(pid1), "closed tab must not kill root");
        assert!(
            s1_descendants.iter().all(|&p| process_is_running(p)),
            "closed tab must not kill grandchild"
        );
        let key_eff = model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("x".into()),
            text: Some("x".into()),
            mods: KeyMods::default(),
        });
        assert!(!key_eff.forward_terminal_key);

        // 3. Reopen from sidebar list -> Running again with same process.
        let eff = model.reduce(AppEvent::Hit {
            target: HitTarget::SessionRow(s1.as_ui_id()),
            pointer_logical: (10.0, 10.0),
        });
        assert_eq!(eff.damage, DamageKind::Chrome);
        assert_eq!(
            model.manager.session(s1).unwrap().info.state,
            SessionState::Running
        );
        assert!(model.manager.session(s1).unwrap().info.tab_open);
        assert_eq!(model.active_session, Some(s1));
        assert_eq!(model.ui.sessions[0].status, SessionStatus::Running);
        assert_eq!(model.manager.session(s1).unwrap().root_pid(), Some(pid1));

        // 4. Session exits on its own while its tab is closed -> exit detected via in-memory wake poll.
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Shell,
            cwd: temp_dir.clone(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 2 127.0.0.1 >NUL & exit /b 7".into()],
        });
        let s2 = model.manager.sessions()[1].info.id;
        assert_eq!(model.active_session, Some(s2));
        let s2_tab_idx = model
            .ui
            .open_tabs
            .iter()
            .position(|id| id == &s2.as_ui_id())
            .expect("s2 open tab");
        let _ = s2_tab_idx;
        model.manager.close_tab(s2);
        model.active_session = Some(s1);
        model.sync_ui();
        assert_eq!(
            model.manager.session(s2).unwrap().info.state,
            SessionState::ClosedTab
        );
        assert_eq!(model.active_session, Some(s1));

        let exit_deadline = Instant::now() + Duration::from_secs(6);
        let mut saw_chrome_on_exit = false;
        while Instant::now() < exit_deadline {
            let wake_eff = model.reduce(AppEvent::TerminalWake);
            if model.manager.session(s2).unwrap().info.state == SessionState::Error(Some(7)) {
                saw_chrome_on_exit = wake_eff.damage == DamageKind::Chrome;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            model.manager.session(s2).unwrap().info.state,
            SessionState::Error(Some(7)),
            "closed-tab session exit code 7 was not detected"
        );
        assert!(
            saw_chrome_on_exit,
            "exit transition must trigger Chrome damage"
        );
        assert!(!model.manager.session(s2).unwrap().info.tab_open);
        assert!(model.manager.session(s2).unwrap().info.unread);
        assert_eq!(model.manager.session(s2).unwrap().root_pid(), None);
        assert_eq!(
            model.ui.session_by_id(&s2.as_ui_id()).unwrap().status,
            SessionStatus::Error(7)
        );

        // 5. Confirmed terminate of s1 -> root + grandchild ping.exe + s1's conhost.exe all exit.
        model.reduce(AppEvent::Hit {
            target: HitTarget::ContextMenuClose(s1.as_ui_id()),
            pointer_logical: (10.0, 10.0),
        });
        assert!(model.ui.confirm.is_some());
        assert_eq!(model.pending_termination, Some(s1));
        let eff = model.reduce(AppEvent::Hit {
            target: HitTarget::ConfirmOk,
            pointer_logical: (10.0, 10.0),
        });
        assert!(!eff.exit_app);
        assert!(model.ui.confirm.is_none());
        assert!(model.manager.session(s1).is_none());
        assert!(!model.views.contains_key(&s1));

        let mut s1_all_pids = vec![pid1];
        s1_all_pids.extend_from_slice(&s1_descendants);
        s1_all_pids.extend_from_slice(&s1_conhosts);
        let leftovers = wait_all_exited(&s1_all_pids, Duration::from_secs(5));
        assert!(
            leftovers.is_empty(),
            "confirmed terminate left processes alive: {leftovers:?} (root={pid1}, desc={s1_descendants:?}, conhost={s1_conhosts:?})"
        );

        // 6. Restart after exit code -> preserves SessionId, tab/list position, and latest cols/rows.
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Shell,
            cwd: temp_dir.clone(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 30 127.0.0.1 >NUL".into()],
        });
        let s3 = model.manager.sessions()[1].info.id;
        assert_eq!(model.manager.session_index(s2), Some(0));
        assert_eq!(model.manager.session_index(s3), Some(1));

        model.reduce(AppEvent::Hit {
            target: HitTarget::SessionRow(s2.as_ui_id()),
            pointer_logical: (10.0, 10.0),
        });
        assert_eq!(model.active_session, Some(s2));
        assert!(model.ui.active_shows_exit_bar());

        model.reduce(AppEvent::ViewportResized {
            cols: 93,
            rows: 35,
            cell_width: 8,
            cell_height: 16,
        });
        assert_eq!(model.views.get(&s2).unwrap().cols, 93);
        assert_eq!(model.views.get(&s2).unwrap().rows, 35);

        model.reduce(AppEvent::Hit {
            target: HitTarget::RestartSession,
            pointer_logical: (10.0, 10.0),
        });
        assert_eq!(
            model.manager.session_index(s2),
            Some(0),
            "restart must preserve session list position"
        );
        assert_eq!(
            model.ui.open_tabs[0],
            s2.as_ui_id(),
            "restart must preserve tab position"
        );
        assert_eq!(
            model.manager.session(s2).unwrap().info.state,
            SessionState::Running
        );
        {
            let term = model
                .manager
                .session(s2)
                .unwrap()
                .terminal()
                .unwrap()
                .term
                .lock();
            assert_eq!(term.columns(), 93, "restart must preserve latest cols");
            assert_eq!(term.screen_lines(), 35, "restart must preserve latest rows");
        }
        let second_exit = Instant::now() + Duration::from_secs(6);
        while Instant::now() < second_exit {
            model.reduce(AppEvent::TerminalWake);
            if model.manager.session(s2).unwrap().info.state == SessionState::Error(Some(7)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            model.manager.session(s2).unwrap().info.state,
            SessionState::Error(Some(7))
        );

        // 7. NotFound session is selectable and restartable once binary becomes available.
        model.reduce(AppEvent::SpawnNamed {
            agent: ProcessAgent::Agy,
            cwd: temp_dir.clone(),
            name: "miny-nonexistent-e2e-agent".into(),
            env_var: "MINY_E2E_FAKE_AGENT_BIN".into(),
        });
        let s4 = model.manager.sessions()[2].info.id;
        assert_eq!(
            model.manager.session(s4).unwrap().info.state,
            SessionState::NotFound
        );
        assert_eq!(model.active_session, Some(s4));
        assert!(model.ui.active_shows_exit_bar());

        // Select another session, then re-select the NotFound session from sidebar.
        model.reduce(AppEvent::Hit {
            target: HitTarget::SessionRow(s3.as_ui_id()),
            pointer_logical: (10.0, 10.0),
        });
        assert_eq!(model.active_session, Some(s3));
        model.reduce(AppEvent::Hit {
            target: HitTarget::SessionRow(s4.as_ui_id()),
            pointer_logical: (10.0, 10.0),
        });
        assert_eq!(model.active_session, Some(s4));
        assert!(model.ui.active_shows_exit_bar());

        // Point env var to the fake recovered script and restart s4 in place.
        let _recovered_env =
            EnvGuard::set("MINY_E2E_FAKE_AGENT_BIN", fake_recovered_cmd.as_os_str());
        model.reduce(AppEvent::Hit {
            target: HitTarget::RestartSession,
            pointer_logical: (10.0, 10.0),
        });
        assert_eq!(
            model.manager.session_index(s4),
            Some(2),
            "NotFound restart must keep session ID and index"
        );
        assert_eq!(
            model.manager.session(s4).unwrap().info.state,
            SessionState::Running
        );
        let pid4 = model
            .manager
            .session(s4)
            .unwrap()
            .root_pid()
            .expect("recovered s4 root pid");
        assert!(process_is_running(pid4));
        let s4_descendants = wait_for_descendants(pid4, Duration::from_secs(5));
        assert!(
            !s4_descendants.is_empty(),
            "recovered s4 grandchild must start"
        );

        // 8. App shutdown cleans all remaining process trees (roots + grandchildren + conhosts).
        let pid3 = model
            .manager
            .session(s3)
            .unwrap()
            .root_pid()
            .expect("s3 root pid");
        let s3_descendants = wait_for_descendants(pid3, Duration::from_secs(5));
        assert!(!s3_descendants.is_empty(), "s3 grandchild must start");
        let mut remaining_pids = vec![pid3, pid4];
        remaining_pids.extend(s3_descendants);
        remaining_pids.extend(s4_descendants);
        remaining_pids.extend(descendant_pids(pid3));
        remaining_pids.extend(descendant_pids(pid4));
        let active_conhosts: Vec<u32> = direct_children_named(current_process_id(), "conhost.exe")
            .into_iter()
            .filter(|pid| !baseline_conhosts.contains(pid))
            .collect();
        remaining_pids.extend(active_conhosts);

        let eff = model.reduce(AppEvent::CloseRequested);
        assert_eq!(eff.damage, DamageKind::Chrome);
        assert!(model.ui.confirm.is_some());
        assert_eq!(model.pending_termination, None);
        let eff = model.reduce(AppEvent::Hit {
            target: HitTarget::ConfirmOk,
            pointer_logical: (10.0, 10.0),
        });
        assert!(eff.exit_app);
        assert!(model.manager.sessions().is_empty());
        assert!(model.views.is_empty());
        assert_eq!(model.active_session, None);

        let shutdown_leftovers = wait_all_exited(&remaining_pids, Duration::from_secs(5));
        assert!(
            shutdown_leftovers.is_empty(),
            "app shutdown left processes alive: {shutdown_leftovers:?}"
        );

        drop(_recovered_env);
        drop(_missing_env);
        drop(_shell_env);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn shift_enter_sends_lf_for_agent_sessions_and_cr_for_shell() {
        let enter = Key::Named(NamedKey::Enter);
        let shift = KeyMods {
            shift: true,
            ..KeyMods::default()
        };
        let plain = KeyMods::default();
        let alt = KeyMods {
            alt: true,
            ..KeyMods::default()
        };
        let ctrl = KeyMods {
            ctrl: true,
            ..KeyMods::default()
        };

        // Agent sessions (Claude/Codex/agy): Shift+Enter -> LF (0x0A, identical to Ctrl+J)
        assert_eq!(
            encode_terminal_key(&enter, None, shift, false, true),
            Some(vec![0x0A])
        );
        assert_eq!(
            encode_terminal_key(&Key::Character("j".into()), None, ctrl, false, true),
            Some(vec![0x0A])
        );
        // Plain Enter in agent session -> CR (0x0D)
        assert_eq!(
            encode_terminal_key(&enter, None, plain, false, true),
            Some(vec![0x0D])
        );
        // Alt+Enter in agent session -> ESC + CR
        assert_eq!(
            encode_terminal_key(&enter, None, alt, false, true),
            Some(vec![0x1B, 0x0D])
        );
        // Plain Shell session: Shift+Enter stays CR (0x0D)
        assert_eq!(
            encode_terminal_key(&enter, None, shift, false, false),
            Some(vec![0x0D])
        );
    }

    #[test]
    fn shift_enter_agent_detection_and_ministur_multiline_composer() {
        let mut model = AppModel::new(Arc::new(|| {}));
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

        // Spawn a Shell session -> active_is_agent_session() must be false
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Shell,
            cwd: cwd.clone(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 10 127.0.0.1 >NUL".into()],
        });
        assert!(!model.active_is_agent_session());

        // Spawn a Claude session -> active_is_agent_session() must be true
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd,
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 10 127.0.0.1 >NUL".into()],
        });
        assert!(model.active_is_agent_session());

        // Switch to Ministür and verify Shift+Enter & Ctrl+Enter create real multiline text
        model.settings.view_mode = ade_state::PersistedViewMode::Ministur;
        model.sync_ui();
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("a".into()),
            text: Some("satir 1".into()),
            mods: KeyMods::default(),
        });
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Enter,
            text: None,
            mods: KeyMods {
                shift: true,
                ..KeyMods::default()
            },
        });
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("b".into()),
            text: Some("satir 2".into()),
            mods: KeyMods::default(),
        });
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Enter,
            text: None,
            mods: KeyMods {
                ctrl: true,
                ..KeyMods::default()
            },
        });
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("c".into()),
            text: Some("satir 3".into()),
            mods: KeyMods::default(),
        });

        assert_eq!(model.composer.text, "satir 1\nsatir 2\nsatir 3");
        match &model.ui.content {
            ade_ui::MainContent::Ministur(data) => {
                assert_eq!(
                    data.composer_text.as_deref(),
                    Some("satir 1\nsatir 2\nsatir 3"),
                    "Ministür composer must preserve real newlines instead of flattening"
                );
                assert!(
                    model.ui.content.input_height() > ade_ui::ministur::MINISTUR_INPUT_HEIGHT,
                    "3-line composer must expand vertically"
                );
            }
            other => panic!("expected Ministur content, got {other:?}"),
        }

        // Plain Enter submits and clears input
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Enter,
            text: None,
            mods: KeyMods::default(),
        });
        assert!(model.composer.text.is_empty());

        model.manager.clear();
    }

    #[test]
    fn tab_switch_uses_narrow_chrome_damage_with_zero_terminal_repaints() {
        let mut model = AppModel::new(Arc::new(|| {}));
        model.motion.reduced_motion = false;
        let mut ui = ade_ui::sample::ui_state_code();
        ui.view_mode = ade_ui::sample::ViewMode::Code;
        ui.content = ade_ui::MainContent::ExternalTerminal { input_bar: None };
        model.ui = ui;

        let layout = WindowLayout::compute(1919.0, 1078.0, 0.0, None);
        model.sync_motion_layout(&layout);
        for _ in 0..80 {
            let _ = model.advance_motion(0.016);
        }
        assert!(!model.is_animating());

        // Switch active tab
        model.ui.active_session = Some("s-ses-odagi".into());
        model.sync_motion_layout(&layout);
        assert!(model.is_animating(), "tab pill & sidebar row should animate");

        let full_area = 1919.0_f32 * 1078.0_f32;
        let mut frames = 0usize;
        while model.is_animating() && frames < 60 {
            let mdmg = model.advance_motion(0.016);
            assert!(
                !mdmg.touches_terminal(),
                "tab switch animation frame {frames} must NOT touch terminal"
            );
            let rects = collect_motion_damage_rects(mdmg, &layout);
            assert!(
                rects.iter().all(|r| !rects_overlap(*r, layout.content)),
                "tab switch damage rects must stay outside terminal content area"
            );
            let area: f32 = rects.iter().map(|r| r.w * r.h).sum();
            let pct = (area / full_area) * 100.0;
            assert!(
                pct < 5.0,
                "tab switch animation dirty area must be < 5% of screen, got {pct:.2}%"
            );
            frames += 1;
        }
        assert!(frames > 0 && frames < 60);
        assert!(!model.is_animating(), "tab switch animation must settle");

        // Theme switch & full-scrim modal snap cleanly in 1 frame (0 extra stall frames)
        model.motion.set_color_theme(ade_ui::ColorTheme::Beyaz);
        assert!(!model.is_animating(), "theme switch must settle in 1 frame");
        model.ui.picker.open = true;
        model.sync_motion_layout(&layout);
        assert!(
            !model.is_animating(),
            "full-scrim modal open must settle in 1 frame without 25 terminal repaints"
        );
    }

    #[test]
    fn wheel_step_accumulator_preserves_fractional_touchpad_deltas_and_resets_on_reversal() {
        let mut accum = 0.0_f64;
        let t0 = Instant::now();
        let mut last = t0;

        // Three smooth upward touchpad ticks (0.4 + 0.4 + 0.4 = 1.2 -> 1 step, 0.2 remainder)
        assert_eq!(accumulate_wheel_steps(&mut accum, &mut last, t0, 0.4), 0);
        assert_eq!(
            accumulate_wheel_steps(&mut accum, &mut last, t0 + Duration::from_millis(20), 0.4),
            0
        );
        assert_eq!(
            accumulate_wheel_steps(&mut accum, &mut last, t0 + Duration::from_millis(40), 0.4),
            1
        );
        assert!((accum - 0.2).abs() < 1e-6);

        // Direction reversal clears stale positive remainder immediately
        assert_eq!(
            accumulate_wheel_steps(&mut accum, &mut last, t0 + Duration::from_millis(60), -0.6),
            0
        );
        assert!((accum + 0.6).abs() < 1e-6);
        assert_eq!(
            accumulate_wheel_steps(&mut accum, &mut last, t0 + Duration::from_millis(80), -0.6),
            -1
        );

        // Idle gap (> 250ms) resets stale remainder
        assert_eq!(
            accumulate_wheel_steps(&mut accum, &mut last, t0 + Duration::from_millis(500), 0.5),
            0
        );
        assert!((accum - 0.5).abs() < 1e-6);
    }

    #[test]
    fn encode_terminal_key_editing_navigation_multiline_and_altgr_table() {
        let none = KeyMods::default();
        let ctrl = KeyMods {
            ctrl: true,
            ..Default::default()
        };
        let alt = KeyMods {
            alt: true,
            ..Default::default()
        };
        let shift = KeyMods {
            shift: true,
            ..Default::default()
        };
        let altgr = KeyMods {
            ctrl: true,
            alt: true,
            shift: false,
        };

        // 1. OS key-repeat events must NEVER be dropped
        assert!(should_process_key_event(ElementState::Pressed, false));
        assert!(should_process_key_event(ElementState::Pressed, true));
        assert!(!should_process_key_event(ElementState::Released, false));
        assert!(!should_process_key_event(ElementState::Released, true));

        // 2. Word delete: Ctrl+Backspace -> 0x17 (Ctrl+W) in both agent and shell; Alt+Backspace -> ESC DEL
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Backspace), None, ctrl, false, true),
            Some(vec![0x17])
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Backspace), None, ctrl, false, false),
            Some(vec![0x17])
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Backspace), None, alt, false, true),
            Some(vec![0x1b, 0x7f])
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Backspace), None, none, false, true),
            Some(vec![0x7f])
        );

        // 3. Forward word delete: Ctrl+Delete / Alt+Delete
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Delete), None, ctrl, false, true),
            Some(b"\x1bd".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Delete), None, ctrl, false, false),
            Some(b"\x1b[3;5~".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Delete), None, alt, false, false),
            Some(b"\x1b[3;3~".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Delete), None, none, false, false),
            Some(b"\x1b[3~".to_vec())
        );

        // 4. Word navigation: Ctrl+Left / Ctrl+Right & Alt+Left / Alt+Right
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::ArrowLeft), None, ctrl, false, true),
            Some(b"\x1bb".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::ArrowRight), None, ctrl, false, true),
            Some(b"\x1bf".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::ArrowLeft), None, ctrl, false, false),
            Some(b"\x1b[1;5D".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::ArrowRight), None, ctrl, false, false),
            Some(b"\x1b[1;5C".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::ArrowLeft), None, alt, false, false),
            Some(b"\x1bb".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::ArrowRight), None, alt, false, false),
            Some(b"\x1bf".to_vec())
        );

        // 5. Modified Up/Down, Shift+Arrows, Home/End, Ctrl+Home/End, Shift+Tab
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::ArrowUp), None, ctrl, false, true),
            Some(b"\x1b[1;5A".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::ArrowDown), None, ctrl, false, true),
            Some(b"\x1b[1;5B".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::ArrowLeft), None, shift, false, false),
            Some(b"\x1b[1;2D".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::ArrowRight), None, shift, false, false),
            Some(b"\x1b[1;2C".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Home), None, none, false, true),
            Some(b"\x1b[H".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::End), None, none, false, true),
            Some(b"\x1b[F".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Home), None, ctrl, false, true),
            Some(b"\x1b[1;5H".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::End), None, ctrl, false, true),
            Some(b"\x1b[1;5F".to_vec())
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Tab), None, shift, false, true),
            Some(b"\x1b[Z".to_vec())
        );

        // 6. Standard readline Ctrl-letter chords (Ctrl+A/E/K/U/W)
        for (letter, expected) in [
            ("a", 0x01u8),
            ("e", 0x05),
            ("k", 0x0b),
            ("u", 0x15),
            ("w", 0x17),
        ] {
            assert_eq!(
                encode_terminal_key(&Key::Character(letter.into()), None, ctrl, false, true),
                Some(vec![expected]),
                "Ctrl+{letter} failed"
            );
        }

        // 7. Multiline Enter in Agent sessions: both Shift+Enter and Ctrl+Enter -> LF (0x0A); Shell keeps CR (0x0D)
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Enter), Some("\r"), shift, false, true),
            Some(vec![b'\n'])
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Enter), Some("\r"), ctrl, false, true),
            Some(vec![b'\n'])
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Enter), Some("\r"), none, false, true),
            Some(vec![b'\r'])
        );
        assert_eq!(
            encode_terminal_key(&Key::Named(NamedKey::Enter), Some("\r"), ctrl, false, false),
            Some(vec![b'\r'])
        );

        // 8. Windows Turkish Q AltGr (`Ctrl+Alt` + printable glyph) & Turkish letters
        for glyph in ["@", "{", "}", "[", "]", "\\", "€", "~", "|", "₺"] {
            assert_eq!(
                encode_terminal_key(&Key::Character(glyph.into()), Some(glyph), altgr, false, true),
                Some(glyph.as_bytes().to_vec()),
                "AltGr glyph {glyph:?} must pass through verbatim"
            );
        }
        for tr_char in ["ç", "ğ", "ı", "İ", "ö", "ş", "ü", "Ç", "Ğ", "Ö", "Ş", "Ü"] {
            assert_eq!(
                encode_terminal_key(&Key::Character(tr_char.into()), Some(tr_char), none, false, true),
                Some(tr_char.as_bytes().to_vec()),
                "Turkish char {tr_char:?} must pass through verbatim"
            );
        }
    }
}
