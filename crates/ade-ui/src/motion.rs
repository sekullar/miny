//! Pure, time-injectable physical motion system for Miny.
//!
//! Features:
//! - Exact analytical damped harmonic oscillator (`SpringState` / `SpringSpec`) with critically
//!   damped and lightly underdamped (gentle overshoot) presets.
//! - Velocity continuity (`set_target` preserves velocity on mid-flight interruptions).
//! - Completely `dt`-independent integration (closed-form solution, unconditionally stable).
//! - Cubic-Bezier easing helpers (`CubicBezier`, `Tween`) and consistent motion tokens.
//! - Respects Windows client-area animation setting (`SPI_GETCLIENTAREAANIMATION` / reduced motion).
//! - Zero idle CPU: `is_animating()` / `needs_frame()` returns `false` once settled so the host
//!   event loop immediately returns to `ControlFlow::Wait`.

use std::collections::HashMap;

use ade_core::{Command, DisplayList, Rect, Rgba};

use crate::hit::HitTarget;
use crate::sample::{CornerBadge, ViewMode};
use crate::state::{AgentKind, QuotaProviderState, UiState};
use crate::theme::{ColorTheme, Theme};

// ---------------------------------------------------------------------------
// Motion Tokens (Operate mode: fast, crisp, physically grounded)
// ---------------------------------------------------------------------------

/// Short feedback duration (120 ms): exits, hover transitions, micro-acknowledgments.
pub const DURATION_SHORT: f32 = 0.120;
/// Medium state-change duration (200 ms): tabs, view toggle, quota bar fill/drain.
pub const DURATION_MEDIUM: f32 = 0.200;
/// Long reveal duration (320 ms): overlays, RAM banner, welcome card stagger.
pub const DURATION_LONG: f32 = 0.320;
/// Window control hover duration (140 ms, harmonized into the shared motion language).
pub const DURATION_WINDOW_HOVER: f32 = 0.140;
/// Exits complete faster than entrances (~70% duration).
pub const EXIT_DURATION_FACTOR: f32 = 0.70;
/// Sibling stagger step (30 ms, within the 20–40 ms guideline).
pub const STAGGER_STEP_SECS: f32 = 0.030;
/// Maximum cumulative stagger delay so lists never feel sluggish.
pub const MAX_STAGGER_TOTAL_SECS: f32 = 0.180;
/// Upper frame rate cap during active animations (60 fps ≈ 16 ms).
pub const ANIMATION_FRAME_INTERVAL_MS: u64 = 16;

// ---------------------------------------------------------------------------
// Reduced Motion (Windows SPI_GETCLIENTAREAANIMATION)
// ---------------------------------------------------------------------------

/// Query the OS preference for reduced client-area animations.
///
/// On Windows, queries `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)`.
/// Returns `true` when animations are disabled (reduced motion active).
#[cfg(windows)]
pub fn system_reduced_motion() -> bool {
    use std::ffi::c_void;
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(
            ui_action: u32,
            ui_param: u32,
            pv_param: *mut c_void,
            f_win_ini: u32,
        ) -> i32;
    }

    let mut enabled: i32 = 1;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&raw mut enabled).cast(),
            0,
        )
    };
    ok != 0 && enabled == 0
}

#[cfg(not(windows))]
pub fn system_reduced_motion() -> bool {
    false
}

// ---------------------------------------------------------------------------
// Color & Geometry Interpolation Helpers
// ---------------------------------------------------------------------------

/// Linearly interpolate two `Rgba` colors with clamped `t` in `[0.0, 1.0]`.
#[inline]
pub fn lerp_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Rgba(
        (f32::from(a.0) * inv + f32::from(b.0) * t).round() as u8,
        (f32::from(a.1) * inv + f32::from(b.1) * t).round() as u8,
        (f32::from(a.2) * inv + f32::from(b.2) * t).round() as u8,
        (f32::from(a.3) * inv + f32::from(b.3) * t).round() as u8,
    )
}

/// Linearly interpolate two scalars.
#[inline]
pub fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

// ---------------------------------------------------------------------------
// Physical Spring Solver (Exact Analytical Damped Harmonic Oscillator)
// ---------------------------------------------------------------------------

/// Physical parameters of a damped spring (`omega` = natural angular frequency rad/s,
/// `zeta` = damping ratio: `1.0` critically damped, `< 1.0` underdamped gentle overshoot).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringSpec {
    pub omega: f32,
    pub zeta: f32,
    pub pos_eps: f32,
    pub vel_eps: f32,
}

impl SpringSpec {
    pub const fn new(omega: f32, zeta: f32) -> Self {
        Self {
            omega,
            zeta,
            pos_eps: 0.001,
            vel_eps: 0.005,
        }
    }

    pub const fn with_epsilon(mut self, pos_eps: f32, vel_eps: f32) -> Self {
        self.pos_eps = pos_eps;
        self.vel_eps = vel_eps;
        self
    }

    /// Critically damped (~200 ms settle, 0% overshoot): tabs, view toggle thumb, hover morphs.
    pub const CRITICALLY_DAMPED: Self = Self::new(28.0, 1.0);

    /// Crisp critically damped exit (~120 ms settle, 0% overshoot): popup/toast/tab exits.
    pub const SNAPPY_EXIT: Self = Self::new(38.0, 1.0);

    /// Lightly underdamped (~220 ms settle, ~1.5% gentle overshoot): popovers, dialogs, welcome cards.
    pub const GENTLE_OVERSHOOT: Self = Self::new(25.0, 0.80);

    /// Calm critically damped slide (~260 ms settle): RAM warning banner, context rings.
    pub const BANNER: Self = Self::new(22.0, 0.96);

    /// Position-space pixel spring (for tab X/W and sidebar Y where values are in pixels).
    pub const PIXEL_SLIDE: Self = Self::new(28.0, 1.0).with_epsilon(0.15, 0.8);

    /// Percentage-space spring (0..100 for context rings).
    pub const PERCENT_RING: Self = Self::new(20.0, 0.95).with_epsilon(0.08, 0.4);

    /// Interactive control hover spring (~130 ms critically damped, 0% overshoot, velocity-preserving).
    pub const INTERACTIVE_HOVER: Self = Self::new(34.0, 1.0);

    /// Interactive control press/rebound spring (tactile mouse-down & crisp spring settle on release).
    pub const INTERACTIVE_PRESS: Self = Self::new(44.0, 0.88);
}

/// Stateful 1D physical spring preserving velocity across target changes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringState {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub spec: SpringSpec,
}

impl SpringState {
    /// Create a settled spring resting at `initial`.
    pub const fn settled(initial: f32, spec: SpringSpec) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            spec,
        }
    }

    /// Create a spring starting at `from` and immediately heading toward `target`.
    pub const fn new(from: f32, target: f32, spec: SpringSpec) -> Self {
        Self {
            value: from,
            velocity: 0.0,
            target,
            spec,
        }
    }

    /// Retarget the spring while **preserving current velocity** for smooth mid-flight interruption.
    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target;
        }
    }

    /// Retarget with a new spring spec (e.g., faster exit spec) while preserving velocity.
    pub fn set_target_with_spec(&mut self, target: f32, spec: SpringSpec) {
        if target.is_finite() {
            self.target = target;
            self.spec = spec;
        }
    }

    /// Snap immediately to `value` with zero velocity (used on reduced motion or initial seed).
    pub fn snap(&mut self, value: f32) {
        if value.is_finite() {
            self.value = value;
            self.target = value;
            self.velocity = 0.0;
        }
    }

    /// Returns `true` when the spring is still in motion and needs another frame.
    pub fn is_animating(&self) -> bool {
        (self.value - self.target).abs() > self.spec.pos_eps
            || self.velocity.abs() > self.spec.vel_eps
    }

    /// Advance the spring by `dt` seconds using the exact analytical solution of the damped
    /// harmonic oscillator. Returns `true` if the visual value changed or is still animating.
    ///
    /// When `reduced_motion` is `true`, snaps instantly to `target` and returns whether value changed.
    pub fn advance(&mut self, dt: f32, reduced_motion: bool) -> bool {
        if reduced_motion {
            let changed = (self.value - self.target).abs() > f32::EPSILON
                || self.velocity.abs() > f32::EPSILON;
            self.value = self.target;
            self.velocity = 0.0;
            return changed;
        }
        if !self.is_animating() {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        if !dt.is_finite() || dt <= 0.0 {
            return true;
        }

        let omega = self.spec.omega.max(0.01);
        let zeta = self.spec.zeta.max(0.01);
        let y0 = self.value - self.target;
        let v0 = self.velocity;

        let (y, v) = if (zeta - 1.0).abs() < 1e-4 {
            // Critically damped: y(t) = (y0 + (v0 + w*y0)*t) * e^(-w*t)
            let exp = (-omega * dt).exp();
            let c2 = v0 + omega * y0;
            let y_next = (y0 + c2 * dt) * exp;
            let v_next = (v0 - omega * c2 * dt) * exp;
            (y_next, v_next)
        } else if zeta < 1.0 {
            // Underdamped (gentle overshoot)
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let decay = (-zeta * omega * dt).exp();
            let cos_t = (wd * dt).cos();
            let sin_t = (wd * dt).sin();
            let a = y0;
            let b = (v0 + zeta * omega * y0) / wd;
            let y_next = decay * (a * cos_t + b * sin_t);
            let v_next = decay
                * ((-zeta * omega * a + wd * b) * cos_t - (zeta * omega * b + wd * a) * sin_t);
            (y_next, v_next)
        } else {
            // Overdamped
            let root = omega * (zeta * zeta - 1.0).sqrt();
            let r1 = -omega * zeta + root;
            let r2 = -omega * zeta - root;
            let c1 = (v0 - r2 * y0) / (r1 - r2);
            let c2 = y0 - c1;
            let e1 = (r1 * dt).exp();
            let e2 = (r2 * dt).exp();
            let y_next = c1 * e1 + c2 * e2;
            let v_next = c1 * r1 * e1 + c2 * r2 * e2;
            (y_next, v_next)
        };

        self.value = self.target + y;
        self.velocity = v;

        if !self.is_animating() {
            self.value = self.target;
            self.velocity = 0.0;
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Cubic-Bezier Easing & Tween
// ---------------------------------------------------------------------------

/// Standard 2D cubic-bezier curve `(0,0) -> (x1,y1) -> (x2,y2) -> (1,1)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CubicBezier {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl CubicBezier {
    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    /// Confident exponential-feel ease-out (`cubic-bezier(0.16, 1, 0.3, 1)`).
    pub const EASE_OUT: Self = Self::new(0.16, 1.0, 0.30, 1.0);
    /// Smooth symmetric ease-in-out (`cubic-bezier(0.4, 0, 0.2, 1)`).
    pub const EASE_IN_OUT: Self = Self::new(0.40, 0.0, 0.20, 1.0);
    /// Swift accelerating exit (`cubic-bezier(0.4, 0, 1, 1)`).
    pub const EASE_IN_EXIT: Self = Self::new(0.40, 0.0, 1.0, 1.0);

    #[inline]
    fn sample_axis(p1: f32, p2: f32, u: f32) -> f32 {
        let a = 1.0 - 3.0 * p2 + 3.0 * p1;
        let b = 3.0 * p2 - 6.0 * p1;
        let c = 3.0 * p1;
        ((a * u + b) * u + c) * u
    }

    #[inline]
    fn sample_axis_deriv(p1: f32, p2: f32, u: f32) -> f32 {
        let a = 1.0 - 3.0 * p2 + 3.0 * p1;
        let b = 3.0 * p2 - 6.0 * p1;
        let c = 3.0 * p1;
        (3.0 * a * u + 2.0 * b) * u + c
    }

    /// Evaluate the curve `y(x)` for normalized progress `t` in `[0.0, 1.0]`.
    pub fn sample(self, t: f32) -> f32 {
        let x = t.clamp(0.0, 1.0);
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        // Newton-Raphson iterations with bisection fallback for guaranteed monotonicity.
        let mut u = x;
        for _ in 0..6 {
            let err = Self::sample_axis(self.x1, self.x2, u) - x;
            if err.abs() < 1e-5 {
                return Self::sample_axis(self.y1, self.y2, u);
            }
            let d = Self::sample_axis_deriv(self.x1, self.x2, u);
            if d.abs() < 1e-5 {
                break;
            }
            u = (u - err / d).clamp(0.0, 1.0);
        }
        let mut lo = 0.0_f32;
        let mut hi = 1.0_f32;
        u = x;
        for _ in 0..12 {
            let cur = Self::sample_axis(self.x1, self.x2, u);
            if (cur - x).abs() < 1e-5 {
                break;
            }
            if cur < x {
                lo = u;
            } else {
                hi = u;
            }
            u = 0.5 * (lo + hi);
        }
        Self::sample_axis(self.y1, self.y2, u)
    }
}

/// Time-based eased tween (used for quota bar fill/drain and window button hover).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tween {
    pub from: f32,
    pub to: f32,
    pub elapsed: f32,
    pub duration: f32,
    pub curve: CubicBezier,
    pub active: bool,
}

impl Tween {
    pub const fn settled(value: f32, duration: f32, curve: CubicBezier) -> Self {
        Self {
            from: value,
            to: value,
            elapsed: duration,
            duration,
            curve,
            active: false,
        }
    }

    pub const fn new(from: f32, to: f32, duration: f32, curve: CubicBezier) -> Self {
        Self {
            from,
            to,
            elapsed: 0.0,
            duration,
            curve,
            active: true,
        }
    }

    pub fn value(&self) -> f32 {
        if !self.active || self.duration <= 0.0 {
            return self.to;
        }
        let p = (self.elapsed / self.duration).clamp(0.0, 1.0);
        lerp_f32(self.from, self.to, self.curve.sample(p))
    }

    pub fn is_animating(&self) -> bool {
        self.active && (self.value() - self.to).abs() > 0.0005
    }

    pub fn set_target(&mut self, target: f32, duration: f32, curve: CubicBezier) {
        if !target.is_finite() || (self.to - target).abs() < 0.0005 {
            return;
        }
        self.from = self.value();
        self.to = target;
        self.elapsed = 0.0;
        self.duration = duration.max(0.001);
        self.curve = curve;
        self.active = true;
    }

    pub fn snap(&mut self, value: f32) {
        self.from = value;
        self.to = value;
        self.elapsed = self.duration;
        self.active = false;
    }

    pub fn advance(&mut self, dt: f32, reduced_motion: bool) -> bool {
        if reduced_motion {
            let was = self.active;
            self.snap(self.to);
            return was;
        }
        if !self.active {
            return false;
        }
        if dt.is_finite() && dt > 0.0 {
            self.elapsed += dt;
        }
        if self.elapsed >= self.duration {
            self.elapsed = self.duration;
            self.active = false;
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Popup, Tab, and UI Motion Snapshot (embedded in `UiState`)
// ---------------------------------------------------------------------------

/// Visual transform applied to floating panels, popovers, menus, dialogs, and toasts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopupTransform {
    /// Scale around card center (`0.96 -> 1.0`).
    pub scale: f32,
    /// Vertical slide offset in logical pixels (`+8.0 -> 0.0`, sliding upward into place).
    pub offset_y: f32,
    /// Opacity multiplier (`0.0 -> 1.0`).
    pub opacity: f32,
}

impl PopupTransform {
    pub const SETTLED: Self = Self {
        scale: 1.0,
        offset_y: 0.0,
        opacity: 1.0,
    };

    /// Derive a subtle, physical popup transform from spring progress `p` (typically `0.0..~1.015`).
    pub fn from_progress(p: f32) -> Self {
        let clamped_opacity = p.clamp(0.0, 1.0);
        // Scale 0.96 -> 1.0 (gentle overshoot caps at <= 1.008)
        let scale = (0.96 + 0.04 * p).clamp(0.94, 1.008);
        // 8 px upward slide into place
        let offset_y = (1.0 - p) * 8.0;
        Self {
            scale,
            offset_y,
            opacity: clamped_opacity,
        }
    }

    pub fn is_identity(self) -> bool {
        (self.scale - 1.0).abs() < 0.0005
            && self.offset_y.abs() < 0.05
            && (self.opacity - 1.0).abs() < 0.001
    }

    /// Transform a card `Rect` around its center and apply vertical slide.
    pub fn apply_rect(self, r: Rect) -> Rect {
        if self.is_identity() {
            return r;
        }
        let nw = r.w * self.scale;
        let nh = r.h * self.scale;
        Rect::new(
            r.x + (r.w - nw) * 0.5,
            r.y + (r.h - nh) * 0.5 + self.offset_y,
            nw,
            nh,
        )
    }

    /// Apply scale (around `anchor`'s center), vertical slide (`offset_y`), and opacity
    /// to all commands pushed into `dl` from `start_idx..`.
    pub fn apply_to_display_list(self, dl: &mut DisplayList, start_idx: usize, anchor: Rect) {
        if self.is_identity() || start_idx >= dl.commands.len() {
            return;
        }
        let cx = anchor.x + anchor.w * 0.5;
        let cy = anchor.y + anchor.h * 0.5;
        let s = self.scale;
        let dy = self.offset_y;
        let tx = |x: f32| cx + (x - cx) * s;
        let ty = |y: f32| cy + (y - cy) * s + dy;
        let tr_rect = |r: Rect| Rect::new(tx(r.x), ty(r.y), r.w * s, r.h * s);

        for cmd in &mut dl.commands[start_idx..] {
            match cmd {
                Command::Rect {
                    rect,
                    radii,
                    stroke,
                    shadow,
                    ..
                } => {
                    *rect = tr_rect(*rect);
                    radii.tl *= s;
                    radii.tr *= s;
                    radii.br *= s;
                    radii.bl *= s;
                    if let Some(st) = stroke {
                        st.width *= s;
                    }
                    if let Some((sx, sy, blur, _)) = shadow {
                        *sx *= s;
                        *sy *= s;
                        *blur *= s;
                    }
                }
                Command::Line {
                    x1,
                    y1,
                    x2,
                    y2,
                    width,
                    ..
                } => {
                    *x1 = tx(*x1);
                    *y1 = ty(*y1);
                    *x2 = tx(*x2);
                    *y2 = ty(*y2);
                    *width *= s;
                }
                Command::Ring {
                    cx: rcx,
                    cy: rcy,
                    r,
                    width,
                    ..
                } => {
                    *rcx = tx(*rcx);
                    *rcy = ty(*rcy);
                    *r *= s;
                    *width *= s;
                }
                Command::Text {
                    x,
                    y,
                    size,
                    max_width,
                    ..
                } => {
                    *x = tx(*x);
                    *y = ty(*y);
                    *size *= s;
                    if let Some(mw) = max_width {
                        *mw *= s;
                    }
                }
                Command::Icon { x, y, size, .. } => {
                    *x = tx(*x);
                    *y = ty(*y);
                    *size *= s;
                }
                Command::PushClip(r) => {
                    *r = tr_rect(*r);
                }
                Command::GradientRect { rect, radii, .. } => {
                    *rect = tr_rect(*rect);
                    radii.tl *= s;
                    radii.tr *= s;
                    radii.br *= s;
                    radii.bl *= s;
                }
                Command::Opacity(a) => {
                    *a = (*a * self.opacity).clamp(0.0, 1.0);
                }
                Command::PopClip | Command::TermGrid { .. } => {}
            }
        }
        if self.opacity < 0.999 {
            dl.commands
                .insert(start_idx, Command::Opacity(self.opacity.clamp(0.0, 1.0)));
            dl.commands.push(Command::Opacity(1.0));
        }
    }
}

impl Default for PopupTransform {
    fn default() -> Self {
        Self::SETTLED
    }
}

/// Per-tab animated open/close state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabAnim {
    pub width_factor: f32,
    pub opacity: f32,
}

impl Default for TabAnim {
    fn default() -> Self {
        Self {
            width_factor: 1.0,
            opacity: 1.0,
        }
    }
}

/// Ghost placeholder for a recently closed tab collapsing smoothly (~120 ms).
#[derive(Debug, Clone, PartialEq)]
pub struct ClosingTabGhost {
    pub insert_before_index: usize,
    pub title: String,
    pub agent: AgentKind,
    pub full_width: f32,
    pub width_factor: f32,
    pub opacity: f32,
}

/// Per-control animated hover and press progress (`0.0..=1.0`, press may gently rebound).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct InteractiveMotion {
    pub hover: f32,
    pub press: f32,
}

impl InteractiveMotion {
    pub const REST: Self = Self {
        hover: 0.0,
        press: 0.0,
    };

    #[inline]
    pub fn is_active(self) -> bool {
        self.hover > 0.002 || self.press.abs() > 0.002
    }
}

/// Regional damage flags returned by `UiMotionController::advance`.
/// Allows `ade-app` to repaint ONLY the animating chrome region or exact hovered control rect
/// without touching the terminal grid.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MotionDamage {
    pub tab_bar: bool,
    pub sidebar: bool,
    pub session_header: bool,
    pub banner: bool,
    pub content: bool,
    pub quota_strip: bool,
    pub overlay: bool,
    pub theme_transition: bool,
    pub dirty_rects: [Rect; 8],
    pub dirty_rect_count: u8,
}

impl MotionDamage {
    pub const fn any(self) -> bool {
        self.tab_bar
            || self.sidebar
            || self.session_header
            || self.banner
            || self.content
            || self.quota_strip
            || self.overlay
            || self.theme_transition
            || self.dirty_rect_count > 0
    }

    pub const fn touches_terminal(self) -> bool {
        self.content || self.banner || self.theme_transition
    }

    /// Record an exact padded bounding rectangle for an animating interactive control.
    pub fn push_dirty_rect(&mut self, r: Rect) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let pad = 6.0;
        let padded = Rect::new(
            (r.x - pad).max(0.0),
            (r.y - pad).max(0.0),
            r.w + pad * 2.0,
            r.h + pad * 2.0,
        );
        let count = usize::from(self.dirty_rect_count);
        if count < self.dirty_rects.len() {
            self.dirty_rects[count] = padded;
            self.dirty_rect_count += 1;
        }
    }

    pub fn dirty_rects(&self) -> &[Rect] {
        &self.dirty_rects[..usize::from(self.dirty_rect_count)]
    }

    pub fn merge(&mut self, other: Self) {
        self.tab_bar |= other.tab_bar;
        self.sidebar |= other.sidebar;
        self.session_header |= other.session_header;
        self.banner |= other.banner;
        self.content |= other.content;
        self.quota_strip |= other.quota_strip;
        self.overlay |= other.overlay;
        self.theme_transition |= other.theme_transition;
        for &r in other.dirty_rects() {
            if usize::from(self.dirty_rect_count) < self.dirty_rects.len() {
                self.dirty_rects[usize::from(self.dirty_rect_count)] = r;
                self.dirty_rect_count += 1;
            }
        }
    }
}

/// Read-only motion snapshot attached to `UiState` and consumed by `ade-ui` painters.
///
/// `Default` is 100% settled (identity transforms), so static renders and existing unit tests
/// continue to produce exact settled visuals with zero boilerplate.
#[derive(Debug, Clone, PartialEq)]
pub struct UiMotionState {
    /// Spring-interpolated `(x, width)` of the focused tab highlight pill (when `Some`).
    pub active_tab_pill: Option<(f32, f32)>,
    /// Per-session-id tab entrance scale (`width_factor`, `opacity`).
    pub tab_anims: HashMap<String, TabAnim>,
    /// Brief collapsing tab ghosts while closing tabs shrink away.
    pub closing_tabs: Vec<ClosingTabGhost>,
    /// Entrance progress (`0.0..1.0`) of delegated child session rows, keyed by [`child_row_key`].
    pub child_enter: HashMap<String, f32>,
    /// Per-session-id sidebar row hover amount (`0.0..=1.0`).
    pub row_hover: HashMap<String, f32>,
    /// Spring-interpolated vertical `y` of the sidebar selected-row highlight pill.
    pub selected_row_y: Option<f32>,
    /// Spring-interpolated context ring percentage per session ID (`0.0..=100.0`).
    pub ring_pct: HashMap<String, f32>,
    /// Spring-interpolated header mini context ring percentage (`0.0..=100.0`).
    pub header_ring_pct: Option<f32>,
    /// Per-session-id corner badge morph progress (`0.0..=1.0`).
    pub badge_pop: HashMap<String, f32>,
    /// Spring-interpolated Code/Ministür toggle thumb (`0.0` = Code, `1.0` = Ministür).
    pub view_toggle_pos: Option<f32>,
    /// RAM warning banner reveal progress (`0.0` hidden above -> `1.0` settled).
    pub banner_reveal: f32,
    /// Welcome agent card staggered entrance progress (`0.0..=1.0`).
    pub welcome_card_enter: [f32; 4],
    /// Welcome agent card hover/selection lift (`0.0..=1.0`).
    pub welcome_card_lift: [f32; 4],
    /// Welcome recent session rows staggered entrance progress.
    pub welcome_row_enter: Vec<f32>,
    /// Animated quota bar fill percentage keyed by `"{provider}:{label}"`.
    pub quota_bar_pct: HashMap<String, f32>,
    /// Per-target hover/press spring snapshot for every interactive [`HitTarget`].
    pub interactive: HashMap<HitTarget, InteractiveMotion>,
    /// Popup transforms for every overlay / menu / panel / toast.
    pub picker: PopupTransform,
    pub context_menu: PopupTransform,
    pub mcp_panel: PopupTransform,
    pub agy_popover: PopupTransform,
    pub settings_panel: PopupTransform,
    pub confirm: PopupTransform,
    pub toast: PopupTransform,
    pub gpu_prompt: PopupTransform,
    /// Animated drag-and-drop overlay opacity/entrance progress (`None` = settled from `UiState::drop_hover`).
    pub drop_hint: Option<f32>,
    /// Low-frequency discrete mascot animation frame (`0` at rest / reduced motion).
    pub mascot_phase: u8,
    /// Current physical pose of the roaming Ministür mascot.
    pub mascot_pose: crate::mascots::MascotPose,
    /// Smooth transition progress when Ministür moves from empty welcome to active messages (`0.0..=1.0`).
    pub ministur_stream_reveal: f32,
}

/// Stable key of a delegated child row (children carry no id of their own).
pub fn child_row_key(parent_id: &str, child: &crate::sample::ChildSessionItem) -> String {
    format!("{parent_id}#{}#{:?}", child.title, child.provider)
}

impl Default for UiMotionState {
    fn default() -> Self {
        Self {
            active_tab_pill: None,
            tab_anims: HashMap::new(),
            closing_tabs: Vec::new(),
            child_enter: HashMap::new(),
            row_hover: HashMap::new(),
            selected_row_y: None,
            ring_pct: HashMap::new(),
            header_ring_pct: None,
            badge_pop: HashMap::new(),
            view_toggle_pos: None,
            banner_reveal: 1.0,
            welcome_card_enter: [1.0; 4],
            welcome_card_lift: [0.0; 4],
            welcome_row_enter: Vec::new(),
            quota_bar_pct: HashMap::new(),
            interactive: HashMap::new(),
            picker: PopupTransform::SETTLED,
            context_menu: PopupTransform::SETTLED,
            mcp_panel: PopupTransform::SETTLED,
            agy_popover: PopupTransform::SETTLED,
            settings_panel: PopupTransform::SETTLED,
            confirm: PopupTransform::SETTLED,
            toast: PopupTransform::SETTLED,
            gpu_prompt: PopupTransform::SETTLED,
            drop_hint: None,
            mascot_phase: 0,
            mascot_pose: crate::mascots::MascotPose::default(),
            ministur_stream_reveal: 1.0,
        }
    }
}

impl UiMotionState {
    /// Lookup animated display percentage for a quota bar, falling back to `actual`.
    pub fn quota_display_pct(&self, provider_key: &str, bar_label: &str, actual: u8) -> f32 {
        let key = format!("{provider_key}:{bar_label}");
        self.quota_bar_pct
            .get(&key)
            .copied()
            .unwrap_or(f32::from(actual))
            .clamp(0.0, 100.0)
    }

    /// Lookup animated context ring percentage for a session ID.
    pub fn session_ring_pct(&self, session_id: &str, actual: u8) -> f32 {
        self.ring_pct
            .get(session_id)
            .copied()
            .unwrap_or(f32::from(actual))
            .clamp(0.0, 100.0)
    }

    /// Lookup animated hover/press progress for an interactive [`HitTarget`].
    pub fn interaction(&self, target: &HitTarget) -> InteractiveMotion {
        self.interactive
            .get(target)
            .copied()
            .unwrap_or(InteractiveMotion::REST)
    }
}

// ---------------------------------------------------------------------------
// Stateful Controller (drives all springs/tweens from `UiState` diffs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ClosingTabSpring {
    insert_before_index: usize,
    title: String,
    agent: AgentKind,
    full_width: f32,
    progress: SpringState,
}

#[derive(Debug, Clone)]
struct StaggeredSpring {
    delay_remaining: f32,
    spring: SpringState,
}

impl StaggeredSpring {
    fn new(delay: f32, spec: SpringSpec) -> Self {
        Self {
            delay_remaining: delay.max(0.0),
            spring: SpringState::new(0.0, 1.0, spec),
        }
    }

    fn is_animating(&self) -> bool {
        self.delay_remaining > 0.0 || self.spring.is_animating()
    }

    fn advance(&mut self, dt: f32, reduced_motion: bool) -> bool {
        if reduced_motion {
            let was = self.is_animating();
            self.delay_remaining = 0.0;
            self.spring.snap(1.0);
            return was;
        }
        if !self.is_animating() {
            return false;
        }
        if self.delay_remaining > 0.0 {
            let consume = dt.min(self.delay_remaining);
            self.delay_remaining -= consume;
            let rem = dt - consume;
            if rem > 0.0 {
                self.spring.advance(rem, false);
            }
            return true;
        }
        self.spring.advance(dt, false)
    }

    fn value(&self) -> f32 {
        self.spring.value
    }
}

#[derive(Debug, Clone, Copy)]
struct InteractiveSpring {
    hover: SpringState,
    press: SpringState,
    rect: Option<Rect>,
}

impl InteractiveSpring {
    fn new(rect: Option<Rect>) -> Self {
        Self {
            hover: SpringState::settled(0.0, SpringSpec::INTERACTIVE_HOVER),
            press: SpringState::settled(0.0, SpringSpec::INTERACTIVE_PRESS),
            rect,
        }
    }

    fn is_animating(&self) -> bool {
        self.hover.is_animating() || self.press.is_animating()
    }

    fn is_resting_zero(&self) -> bool {
        !self.is_animating() && self.hover.value <= 0.002 && self.press.value.abs() <= 0.002
    }
}

/// Pure, time-injectable animation controller synchronizing all physical UI transitions.
#[derive(Debug, Clone)]
pub struct UiMotionController {
    pub reduced_motion: bool,
    // Unified per-target interactive hover/press springs (bounded to active + decaying targets)
    hovered_target: Option<HitTarget>,
    pressed_target: Option<HitTarget>,
    interactive: HashMap<HitTarget, InteractiveSpring>,
    // Soft theme crossfade tween (120 ms ease-out; snaps on reduced motion)
    prev_theme: ColorTheme,
    active_theme: ColorTheme,
    theme_tween: Tween,
    // Window buttons hover (harmonized into shared motion system)
    window_hover_target: Option<usize>,
    window_hover: [Tween; 3],
    // Tab bar springs
    tab_bar_rect: Option<Rect>,
    tab_pill_x: Option<SpringState>,
    tab_pill_w: Option<SpringState>,
    tab_open_springs: HashMap<String, SpringState>,
    closing_tabs: Vec<ClosingTabSpring>,
    known_open_tabs: Vec<(String, String, AgentKind)>,
    last_active_session: Option<String>,
    // Sidebar springs
    sidebar_rect: Option<Rect>,
    hovered_row_id: Option<String>,
    row_hover_springs: HashMap<String, SpringState>,
    selected_row_y: Option<SpringState>,
    ring_springs: HashMap<String, SpringState>,
    header_ring_spring: Option<SpringState>,
    known_badges: HashMap<String, CornerBadge>,
    badge_springs: HashMap<String, SpringState>,
    child_springs: HashMap<String, SpringState>,
    known_children: std::collections::HashSet<String>,
    // View toggle thumb (0.0 Code .. 1.0 Ministür)
    view_toggle: SpringState,
    // RAM banner
    banner_visible: bool,
    banner_spring: SpringState,
    // Welcome screen stagger & card lift
    in_welcome: bool,
    hovered_welcome_card: Option<usize>,
    welcome_cards: [StaggeredSpring; 4],
    welcome_card_lift: [SpringState; 4],
    welcome_rows: Vec<StaggeredSpring>,
    // Quota bars (ease-out on first fill and value changes)
    quota_bars: HashMap<String, Tween>,
    // Overlay / dialog / menu / toast springs
    picker_open: bool,
    picker_spring: SpringState,
    context_menu_open: bool,
    context_menu_spring: SpringState,
    mcp_open: bool,
    mcp_spring: SpringState,
    agy_popover_open: bool,
    agy_popover_spring: SpringState,
    settings_open: bool,
    settings_spring: SpringState,
    confirm_open: bool,
    confirm_spring: SpringState,
    toast_key: Option<String>,
    toast_spring: SpringState,
    gpu_prompt_open: bool,
    gpu_prompt_spring: SpringState,
    drop_hover: bool,
    drop_hint_spring: SpringState,
    ministur_was_empty: Option<bool>,
    ministur_reveal_spring: SpringState,
    initialized: bool,
}

impl Default for UiMotionController {
    fn default() -> Self {
        Self::new(false)
    }
}

impl UiMotionController {
    pub fn new(reduced_motion: bool) -> Self {
        Self {
            reduced_motion,
            hovered_target: None,
            pressed_target: None,
            interactive: HashMap::new(),
            prev_theme: ColorTheme::Nane,
            active_theme: ColorTheme::Nane,
            theme_tween: Tween::settled(1.0, DURATION_SHORT, CubicBezier::EASE_OUT),
            window_hover_target: None,
            window_hover: [Tween::settled(0.0, DURATION_WINDOW_HOVER, CubicBezier::EASE_OUT); 3],
            tab_bar_rect: None,
            tab_pill_x: None,
            tab_pill_w: None,
            tab_open_springs: HashMap::new(),
            closing_tabs: Vec::new(),
            known_open_tabs: Vec::new(),
            last_active_session: None,
            sidebar_rect: None,
            hovered_row_id: None,
            row_hover_springs: HashMap::new(),
            selected_row_y: None,
            ring_springs: HashMap::new(),
            header_ring_spring: None,
            known_badges: HashMap::new(),
            badge_springs: HashMap::new(),
            child_springs: HashMap::new(),
            known_children: std::collections::HashSet::new(),
            view_toggle: SpringState::settled(0.0, SpringSpec::CRITICALLY_DAMPED),
            banner_visible: false,
            banner_spring: SpringState::settled(0.0, SpringSpec::BANNER),
            in_welcome: false,
            hovered_welcome_card: None,
            welcome_cards: [
                StaggeredSpring::new(0.0, SpringSpec::GENTLE_OVERSHOOT),
                StaggeredSpring::new(STAGGER_STEP_SECS, SpringSpec::GENTLE_OVERSHOOT),
                StaggeredSpring::new(STAGGER_STEP_SECS * 2.0, SpringSpec::GENTLE_OVERSHOOT),
                StaggeredSpring::new(STAGGER_STEP_SECS * 3.0, SpringSpec::GENTLE_OVERSHOOT),
            ],
            welcome_card_lift: [SpringState::settled(0.0, SpringSpec::CRITICALLY_DAMPED); 4],
            welcome_rows: Vec::new(),
            quota_bars: HashMap::new(),
            picker_open: false,
            picker_spring: SpringState::settled(0.0, SpringSpec::GENTLE_OVERSHOOT),
            context_menu_open: false,
            context_menu_spring: SpringState::settled(0.0, SpringSpec::GENTLE_OVERSHOOT),
            mcp_open: false,
            mcp_spring: SpringState::settled(0.0, SpringSpec::GENTLE_OVERSHOOT),
            agy_popover_open: false,
            agy_popover_spring: SpringState::settled(0.0, SpringSpec::GENTLE_OVERSHOOT),
            settings_open: false,
            settings_spring: SpringState::settled(0.0, SpringSpec::GENTLE_OVERSHOOT),
            confirm_open: false,
            confirm_spring: SpringState::settled(0.0, SpringSpec::GENTLE_OVERSHOOT),
            toast_key: None,
            toast_spring: SpringState::settled(0.0, SpringSpec::GENTLE_OVERSHOOT),
            gpu_prompt_open: false,
            gpu_prompt_spring: SpringState::settled(0.0, SpringSpec::GENTLE_OVERSHOOT),
            drop_hover: false,
            drop_hint_spring: SpringState::settled(0.0, SpringSpec::CRITICALLY_DAMPED),
            ministur_was_empty: None,
            ministur_reveal_spring: SpringState::settled(1.0, SpringSpec::CRITICALLY_DAMPED),
            initialized: false,
        }
    }

    /// Update unified pointer hover from a single hit-test result.
    ///
    /// - Rejects non-hoverable containers (`Terminal`, `None`, `TitleDrag`, backdrops) and disabled controls.
    /// - Preserves velocity when interrupting a mid-flight fade.
    /// - Automatically harmonizes window buttons, sidebar rows, and welcome agent cards.
    pub fn set_pointer_hover(
        &mut self,
        target: Option<HitTarget>,
        rect: Option<Rect>,
        state: &UiState,
    ) -> bool {
        let filtered = target.filter(|t| t.is_enabled_in(state));
        let mut changed = false;

        if self.hovered_target != filtered {
            if let Some(prev) = self.hovered_target.take()
                && let Some(sp) = self.interactive.get_mut(&prev)
            {
                if self.reduced_motion {
                    sp.hover.snap(0.0);
                } else {
                    sp.hover.set_target_with_spec(0.0, SpringSpec::SNAPPY_EXIT);
                }
            }
            if let Some(next) = filtered.clone() {
                let sp = self
                    .interactive
                    .entry(next.clone())
                    .or_insert_with(|| InteractiveSpring::new(rect));
                if rect.is_some() {
                    sp.rect = rect;
                }
                if self.reduced_motion {
                    sp.hover.snap(1.0);
                } else {
                    sp.hover
                        .set_target_with_spec(1.0, SpringSpec::INTERACTIVE_HOVER);
                }
                self.hovered_target = Some(next);
            }
            changed = true;
        } else if let (Some(cur), Some(r)) = (&self.hovered_target, rect)
            && let Some(sp) = self.interactive.get_mut(cur)
        {
            sp.rect = Some(r);
        }

        // Keep dedicated legacy hover channels harmonized from the exact same hit-test target.
        let win_idx = match &self.hovered_target {
            Some(HitTarget::WindowMinimize) => Some(0),
            Some(HitTarget::WindowMaximize) => Some(1),
            Some(HitTarget::WindowClose) => Some(2),
            _ => None,
        };
        changed |= self.set_window_hover(win_idx);

        let row_id = match &self.hovered_target {
            Some(HitTarget::SessionRow(id) | HitTarget::SessionRowMenu(id)) => Some(id.clone()),
            _ => None,
        };
        changed |= self.set_row_hover(row_id);

        let welcome_idx = match &self.hovered_target {
            Some(HitTarget::WelcomeAgent(i)) => Some(*i),
            _ => None,
        };
        changed |= self.set_welcome_card_hover(welcome_idx);

        changed
    }

    /// Update unified pointer pressed state (`Some(target)` on mouse-down, `None` on mouse-up).
    pub fn set_pointer_pressed(
        &mut self,
        target: Option<HitTarget>,
        rect: Option<Rect>,
        state: &UiState,
    ) -> bool {
        let filtered = target.filter(|t| t.is_enabled_in(state));
        if self.pressed_target == filtered {
            return false;
        }
        if let Some(prev) = self.pressed_target.take()
            && let Some(sp) = self.interactive.get_mut(&prev)
        {
            if self.reduced_motion {
                sp.press.snap(0.0);
            } else {
                sp.press
                    .set_target_with_spec(0.0, SpringSpec::INTERACTIVE_PRESS);
            }
        }
        if let Some(next) = filtered {
            let sp = self
                .interactive
                .entry(next.clone())
                .or_insert_with(|| InteractiveSpring::new(rect));
            if rect.is_some() {
                sp.rect = rect;
            }
            if self.reduced_motion {
                sp.press.snap(1.0);
            } else {
                sp.press
                    .set_target_with_spec(1.0, SpringSpec::INTERACTIVE_PRESS);
            }
            self.pressed_target = Some(next);
        }
        true
    }

    /// Fade out all active pointer hover/press states (invoked on `WindowEvent::CursorLeft`).
    pub fn clear_pointer(&mut self, state: &UiState) -> bool {
        let a = self.set_pointer_hover(None, None, state);
        let b = self.set_pointer_pressed(None, None, state);
        a || b
    }

    /// Number of currently tracked interactive hover/press springs (bounded to active + decaying).
    pub fn active_interactive_count(&self) -> usize {
        self.interactive.len()
    }

    /// Switch color theme in a single crisp frame (avoids 8 consecutive full-screen 8M-pixel
    /// CPU crossfade repaints at 2x DPI while preserving zero idle cost).
    pub fn set_color_theme(&mut self, next: ColorTheme) -> bool {
        if self.active_theme == next {
            return false;
        }
        self.prev_theme = self.active_theme;
        self.active_theme = next;
        self.theme_tween.snap(1.0);
        true
    }

    /// Record logical bounding rects of `tab_bar` and `sidebar` so sliding tab-pill and
    /// selected-row springs emit tight sub-rects instead of full-region repaints.
    pub fn set_motion_bounds(&mut self, tab_bar: Rect, sidebar: Rect) {
        self.tab_bar_rect = Some(tab_bar);
        self.sidebar_rect = Some(sidebar);
    }

    /// Snap immediately to `theme` with no transition (used when hydrating persisted state at startup).
    pub fn snap_color_theme(&mut self, theme: ColorTheme) {
        self.prev_theme = theme;
        self.active_theme = theme;
        self.theme_tween.snap(1.0);
    }

    /// Resolve the current (possibly cross-fading) [`Theme`].
    pub fn resolved_theme(&self) -> Theme {
        if !self.theme_tween.is_animating() || self.prev_theme == self.active_theme {
            Theme::for_color_theme(self.active_theme)
        } else {
            Theme::blended(self.prev_theme, self.active_theme, self.theme_tween.value())
        }
    }

    /// Update the hovered window control button (`Some(0..3)` or `None`).
    pub fn set_window_hover(&mut self, target: Option<usize>) -> bool {
        if self.window_hover_target == target {
            return false;
        }
        self.window_hover_target = target;
        for i in 0..3 {
            let goal = if target == Some(i) { 1.0 } else { 0.0 };
            let dur = if goal > 0.5 {
                DURATION_WINDOW_HOVER
            } else {
                DURATION_WINDOW_HOVER * EXIT_DURATION_FACTOR
            };
            let curve = if goal > 0.5 {
                CubicBezier::EASE_OUT
            } else {
                CubicBezier::EASE_IN_OUT
            };
            if self.reduced_motion {
                self.window_hover[i].snap(goal);
            } else {
                self.window_hover[i].set_target(goal, dur, curve);
            }
        }
        true
    }

    /// Update hovered sidebar session row ID.
    pub fn set_row_hover(&mut self, row_id: Option<String>) -> bool {
        if self.hovered_row_id == row_id {
            return false;
        }
        if let Some(prev) = &self.hovered_row_id
            && let Some(sp) = self.row_hover_springs.get_mut(prev)
        {
            if self.reduced_motion {
                sp.snap(0.0);
            } else {
                sp.set_target_with_spec(0.0, SpringSpec::SNAPPY_EXIT);
            }
        }
        if let Some(next) = &row_id {
            let sp = self
                .row_hover_springs
                .entry(next.clone())
                .or_insert_with(|| SpringState::settled(0.0, SpringSpec::CRITICALLY_DAMPED));
            if self.reduced_motion {
                sp.snap(1.0);
            } else {
                sp.set_target_with_spec(1.0, SpringSpec::CRITICALLY_DAMPED);
            }
        }
        self.hovered_row_id = row_id;
        true
    }

    /// Update hovered/selected welcome agent card (`0..4`).
    pub fn set_welcome_card_hover(&mut self, idx: Option<usize>) -> bool {
        if self.hovered_welcome_card == idx {
            return false;
        }
        self.hovered_welcome_card = idx;
        for i in 0..4 {
            let goal = if idx == Some(i) { 1.0 } else { 0.0 };
            if self.reduced_motion {
                self.welcome_card_lift[i].snap(goal);
            } else {
                self.welcome_card_lift[i].set_target_with_spec(
                    goal,
                    if goal > 0.5 {
                        SpringSpec::CRITICALLY_DAMPED
                    } else {
                        SpringSpec::SNAPPY_EXIT
                    },
                );
            }
        }
        true
    }

    /// Update target coordinates for the active tab highlight pill (computed from layout).
    pub fn set_active_tab_rect(&mut self, rect: Option<(f32, f32)>) {
        match rect {
            Some((x, w)) => match (&mut self.tab_pill_x, &mut self.tab_pill_w) {
                (Some(sx), Some(sw)) => {
                    if self.reduced_motion {
                        sx.snap(x);
                        sw.snap(w);
                    } else {
                        sx.set_target(x);
                        sw.set_target(w);
                    }
                }
                _ => {
                    self.tab_pill_x = Some(SpringState::settled(x, SpringSpec::PIXEL_SLIDE));
                    self.tab_pill_w = Some(SpringState::settled(w, SpringSpec::PIXEL_SLIDE));
                }
            },
            None => {
                self.tab_pill_x = None;
                self.tab_pill_w = None;
            }
        }
    }

    /// Update target Y coordinate for the active sidebar row highlight pill.
    pub fn set_selected_row_y(&mut self, y: Option<f32>) {
        match y {
            Some(target_y) => match &mut self.selected_row_y {
                Some(sp) => {
                    if self.reduced_motion {
                        sp.snap(target_y);
                    } else {
                        sp.set_target(target_y);
                    }
                }
                None => {
                    self.selected_row_y =
                        Some(SpringState::settled(target_y, SpringSpec::PIXEL_SLIDE));
                }
            },
            None => {
                self.selected_row_y = None;
            }
        }
    }

    /// Synchronize controller targets against the latest `UiState` (called whenever model state updates).
    pub fn sync_targets(&mut self, ui: &UiState) {
        let first_sync = !self.initialized;
        self.initialized = true;

        // 0. Color theme synchronization (snaps on first sync or reduced motion)
        if first_sync || self.reduced_motion {
            self.prev_theme = ui.color_theme;
            self.active_theme = ui.color_theme;
            self.theme_tween.snap(1.0);
        } else if self.active_theme != ui.color_theme {
            self.set_color_theme(ui.color_theme);
        }

        // 1. Tabs open / close transitions
        let current_tabs: Vec<(String, String, AgentKind)> = ui
            .open_tabs
            .iter()
            .map(|id| {
                let entry = ui.session_by_id(id);
                let title = entry.map_or_else(|| id.clone(), |e| e.title.clone());
                let agent = entry.map_or(AgentKind::Shell, |e| e.agent);
                (id.clone(), title, agent)
            })
            .collect();

        if first_sync || self.reduced_motion {
            self.tab_open_springs.clear();
            for (id, _, _) in &current_tabs {
                self.tab_open_springs
                    .insert(id.clone(), SpringState::settled(1.0, SpringSpec::CRITICALLY_DAMPED));
            }
            self.closing_tabs.clear();
        } else {
            // Detect newly opened tabs
            for (id, _, _) in &current_tabs {
                if !self.known_open_tabs.iter().any(|(k, _, _)| k == id) {
                    self.tab_open_springs.insert(
                        id.clone(),
                        SpringState::new(0.0, 1.0, SpringSpec::CRITICALLY_DAMPED),
                    );
                }
            }
            // Detect newly closed tabs -> spawn brief collapsing ghost
            for (old_idx, (old_id, old_title, old_agent)) in self.known_open_tabs.iter().enumerate() {
                if !current_tabs.iter().any(|(k, _, _)| k == old_id) {
                    let approx_w = (76.0 + (old_title.chars().count() as f32) * 7.6).clamp(110.0, 220.0);
                    self.closing_tabs.push(ClosingTabSpring {
                        insert_before_index: old_idx.min(current_tabs.len()),
                        title: old_title.clone(),
                        agent: *old_agent,
                        full_width: approx_w,
                        progress: SpringState::new(1.0, 0.0, SpringSpec::SNAPPY_EXIT),
                    });
                    self.tab_open_springs.remove(old_id);
                }
            }
        }
        self.known_open_tabs = current_tabs;

        // 2. View mode sliding thumb (Code = 0.0, Ministür = 1.0)
        let toggle_goal = match ui.view_mode {
            ViewMode::Code => 0.0,
            ViewMode::Ministur => 1.0,
        };
        if first_sync || self.reduced_motion {
            self.view_toggle.snap(toggle_goal);
        } else {
            self.view_toggle.set_target(toggle_goal);
        }

        // 3. Context rings & corner badges
        let active_ids: Vec<&str> = ui.sessions.iter().map(|s| s.id.as_str()).collect();
        self.ring_springs.retain(|k, _| active_ids.contains(&k.as_str()));
        self.badge_springs.retain(|k, _| active_ids.contains(&k.as_str()));
        self.known_badges.retain(|k, _| active_ids.contains(&k.as_str()));
        self.row_hover_springs.retain(|k, _| active_ids.contains(&k.as_str()));

        // 3b. Delegated child rows slide in from beneath their parent session.
        let mut current_children: std::collections::HashSet<String> = std::collections::HashSet::new();
        for s in &ui.sessions {
            for child in &s.children {
                let key = child_row_key(&s.id, child);
                if !self.known_children.contains(&key) && !first_sync && !self.reduced_motion {
                    self.child_springs
                        .insert(key.clone(), SpringState::new(0.0, 1.0, SpringSpec::CRITICALLY_DAMPED));
                }
                current_children.insert(key);
            }
        }
        self.child_springs.retain(|k, _| current_children.contains(k));
        self.known_children = current_children;

        for s in &ui.sessions {
            if let Some(pct) = s.context_pct() {
                let target = f32::from(pct);
                match self.ring_springs.get_mut(&s.id) {
                    Some(sp) => {
                        if self.reduced_motion {
                            sp.snap(target);
                        } else {
                            sp.set_target(target);
                        }
                    }
                    None => {
                        let initial = if first_sync || self.reduced_motion {
                            target
                        } else {
                            0.0
                        };
                        self.ring_springs.insert(
                            s.id.clone(),
                            SpringState::new(initial, target, SpringSpec::PERCENT_RING),
                        );
                    }
                }
            }

            let badge = s.corner_badge();
            let prev_badge = self.known_badges.insert(s.id.clone(), badge);
            if !first_sync
                && !self.reduced_motion
                && prev_badge.is_some_and(|prev| prev != badge)
                && badge != CornerBadge::None
            {
                self.badge_springs.insert(
                    s.id.clone(),
                    SpringState::new(0.25, 1.0, SpringSpec::GENTLE_OVERSHOOT),
                );
            }
        }

        let active_session_changed = self.last_active_session != ui.active_session;
        if active_session_changed {
            self.last_active_session = ui.active_session.clone();
        }
        if let Some(pct) = ui.active_entry().and_then(|s| s.context_pct()) {
            let target = f32::from(pct);
            match &mut self.header_ring_spring {
                Some(sp) => {
                    if self.reduced_motion || active_session_changed {
                        sp.snap(target);
                    } else {
                        sp.set_target(target);
                    }
                }
                None => {
                    let initial = if first_sync || self.reduced_motion || active_session_changed {
                        target
                    } else {
                        0.0
                    };
                    self.header_ring_spring =
                        Some(SpringState::new(initial, target, SpringSpec::PERCENT_RING));
                }
            }
        } else {
            self.header_ring_spring = None;
        }

        // 4. RAM warning banner slide-down reveal
        let banner_now = ui.banner.is_some();
        if banner_now != self.banner_visible {
            self.banner_visible = banner_now;
            if banner_now {
                if self.reduced_motion {
                    self.banner_spring.snap(1.0);
                } else {
                    self.banner_spring = SpringState::new(0.0, 1.0, SpringSpec::BANNER);
                }
            } else {
                self.banner_spring.snap(0.0);
            }
        }

        // 5. Welcome screen staggered entrance
        let welcome_rows_len = match &ui.content {
            crate::render::MainContent::Welcome { sessions, .. } => Some(sessions.len().min(8)),
            _ => None,
        };
        let now_welcome = welcome_rows_len.is_some();
        if now_welcome && !self.in_welcome {
            self.in_welcome = true;
            for (i, card) in self.welcome_cards.iter_mut().enumerate() {
                let delay = ((i as f32) * STAGGER_STEP_SECS).min(MAX_STAGGER_TOTAL_SECS);
                *card = StaggeredSpring::new(delay, SpringSpec::GENTLE_OVERSHOOT);
                if self.reduced_motion {
                    card.advance(1.0, true);
                }
            }
            let count = welcome_rows_len.unwrap_or(0);
            self.welcome_rows = (0..count)
                .map(|i| {
                    let delay = ((i as f32) * STAGGER_STEP_SECS + 0.08).min(MAX_STAGGER_TOTAL_SECS);
                    let mut st = StaggeredSpring::new(delay, SpringSpec::CRITICALLY_DAMPED);
                    if self.reduced_motion {
                        st.advance(1.0, true);
                    }
                    st
                })
                .collect();
        } else if !now_welcome {
            self.in_welcome = false;
        } else if let Some(count) = welcome_rows_len
            && self.welcome_rows.len() != count
        {
            self.welcome_rows.resize_with(count, || {
                let mut st = StaggeredSpring::new(0.0, SpringSpec::CRITICALLY_DAMPED);
                st.advance(1.0, true);
                st
            });
        }

        // 6. Quota bar fills (ease-out on first appearance from 0% and on value changes)
        for q in &ui.quota {
            if let QuotaProviderState::Data(data) = q {
                let pkey = data.provider.icon_name();
                for bar in &data.bars {
                    if let Some(pct) = bar.remaining_pct {
                        let key = format!("{pkey}:{}", bar.label);
                        let target = f32::from(ui.quota_display_mode.display_pct(pct));
                        match self.quota_bars.get_mut(&key) {
                            Some(tw) => {
                                if self.reduced_motion {
                                    tw.snap(target);
                                } else {
                                    tw.set_target(target, DURATION_MEDIUM, CubicBezier::EASE_OUT);
                                }
                            }
                            None => {
                                let tw = if self.reduced_motion {
                                    Tween::settled(target, DURATION_MEDIUM, CubicBezier::EASE_OUT)
                                } else {
                                    // Smooth initial fill from 0% -> target% on first data arrival!
                                    Tween::new(0.0, target, DURATION_LONG, CubicBezier::EASE_OUT)
                                };
                                self.quota_bars.insert(key, tw);
                            }
                        }
                    }
                }
            }
        }

        // 7. Popups / panels / dialogs / toast
        // Full-scrim centered modals (Picker / Settings / Confirm) snap in 1 crisp frame so
        // software rendering never re-rasterizes an 8,000-cell terminal behind the modal card
        // for 25 frames on 2x DPI displays.
        sync_popup(&mut self.picker_open, ui.picker.open, &mut self.picker_spring, true);
        sync_popup(
            &mut self.context_menu_open,
            ui.context_menu.is_some(),
            &mut self.context_menu_spring,
            self.reduced_motion,
        );
        sync_popup(
            &mut self.mcp_open,
            ui.mcp_panel.is_some(),
            &mut self.mcp_spring,
            self.reduced_motion,
        );
        sync_popup(
            &mut self.agy_popover_open,
            ui.agy_popover.is_some(),
            &mut self.agy_popover_spring,
            self.reduced_motion,
        );
        sync_popup(
            &mut self.settings_open,
            ui.settings_panel.is_some(),
            &mut self.settings_spring,
            true,
        );
        sync_popup(
            &mut self.confirm_open,
            ui.confirm.is_some(),
            &mut self.confirm_spring,
            true,
        );
        sync_popup(
            &mut self.gpu_prompt_open,
            ui.gpu_prompt.is_some(),
            &mut self.gpu_prompt_spring,
            self.reduced_motion,
        );

        // Drag-and-drop overlay: smooth entrance AND smooth exit fade-out
        if ui.drop_hover != self.drop_hover {
            self.drop_hover = ui.drop_hover;
            let goal = if ui.drop_hover { 1.0 } else { 0.0 };
            if first_sync || self.reduced_motion {
                self.drop_hint_spring.snap(goal);
            } else {
                let spec = if ui.drop_hover {
                    SpringSpec::CRITICALLY_DAMPED
                } else {
                    SpringSpec::SNAPPY_EXIT
                };
                self.drop_hint_spring.set_target_with_spec(goal, spec);
            }
        }

        // Ministür empty-welcome -> active-conversation smooth reveal transition
        let next_ministur_empty = match &ui.content {
            crate::render::MainContent::Ministur(d) => Some(d.empty_state.is_some() && d.blocks.is_empty()),
            _ => None,
        };
        if next_ministur_empty != self.ministur_was_empty {
            let transitioned_to_messages =
                self.ministur_was_empty == Some(true) && next_ministur_empty == Some(false);
            self.ministur_was_empty = next_ministur_empty;
            if transitioned_to_messages && !first_sync && !self.reduced_motion {
                self.ministur_reveal_spring =
                    SpringState::new(0.0, 1.0, SpringSpec::CRITICALLY_DAMPED);
            } else {
                self.ministur_reveal_spring.snap(1.0);
            }
        }

        let next_toast_key = ui
            .toast
            .as_ref()
            .map(|t| format!("{}:{}", t.title, t.body.as_deref().unwrap_or("")));
        if next_toast_key != self.toast_key {
            self.toast_key = next_toast_key;
            if self.toast_key.is_some() {
                if self.reduced_motion {
                    self.toast_spring.snap(1.0);
                } else {
                    self.toast_spring = SpringState::new(0.0, 1.0, SpringSpec::GENTLE_OVERSHOOT);
                }
            } else {
                self.toast_spring.snap(0.0);
            }
        }
    }

    /// Returns `true` if any window-button hover tween is currently animating.
    pub fn is_window_hover_animating(&self) -> bool {
        !self.reduced_motion && self.window_hover.iter().any(Tween::is_animating)
    }

    /// Returns `true` if ANY animation is currently active and needs another frame.
    /// When `false`, the app event loop returns to `ControlFlow::Wait` (0% idle CPU).
    pub fn is_animating(&self) -> bool {
        if self.reduced_motion {
            return false;
        }
        self.window_hover.iter().any(Tween::is_animating)
            || self.interactive.values().any(InteractiveSpring::is_animating)
            || self.theme_tween.is_animating()
            || self.tab_pill_x.as_ref().is_some_and(SpringState::is_animating)
            || self.tab_pill_w.as_ref().is_some_and(SpringState::is_animating)
            || self.tab_open_springs.values().any(SpringState::is_animating)
            || !self.closing_tabs.is_empty()
            || self.row_hover_springs.values().any(SpringState::is_animating)
            || self
                .selected_row_y
                .as_ref()
                .is_some_and(SpringState::is_animating)
            || self.ring_springs.values().any(SpringState::is_animating)
            || self
                .header_ring_spring
                .as_ref()
                .is_some_and(SpringState::is_animating)
            || self.badge_springs.values().any(SpringState::is_animating)
            || self.child_springs.values().any(SpringState::is_animating)
            || self.view_toggle.is_animating()
            || (self.banner_visible && self.banner_spring.is_animating())
            || (self.in_welcome
                && (self.welcome_cards.iter().any(StaggeredSpring::is_animating)
                    || self.welcome_card_lift.iter().any(SpringState::is_animating)
                    || self.welcome_rows.iter().any(StaggeredSpring::is_animating)))
            || self.quota_bars.values().any(Tween::is_animating)
            || (self.picker_open && self.picker_spring.is_animating())
            || (self.context_menu_open && self.context_menu_spring.is_animating())
            || (self.mcp_open && self.mcp_spring.is_animating())
            || (self.agy_popover_open && self.agy_popover_spring.is_animating())
            || (self.settings_open && self.settings_spring.is_animating())
            || (self.confirm_open && self.confirm_spring.is_animating())
            || (self.toast_key.is_some() && self.toast_spring.is_animating())
            || (self.gpu_prompt_open && self.gpu_prompt_spring.is_animating())
            || self.drop_hint_spring.is_animating()
            || self.ministur_reveal_spring.is_animating()
    }

    /// Advance all active springs/tweens by `dt` seconds and return regional [`MotionDamage`].
    pub fn advance(&mut self, dt: f32) -> MotionDamage {
        let rm = self.reduced_motion;
        let mut dmg = MotionDamage::default();

        // Color theme crossfade
        if self.theme_tween.advance(dt, rm) {
            dmg.theme_transition = true;
        }

        // Per-target interactive hover/press springs (only active/decaying targets exist in map)
        for (target, sp) in &mut self.interactive {
            let h_changed = sp.hover.advance(dt, rm);
            let p_changed = sp.press.advance(dt, rm);
            if h_changed || p_changed {
                if let Some(rect) = sp.rect {
                    dmg.push_dirty_rect(rect);
                } else {
                    mark_target_region(target, &mut dmg);
                }
            }
        }
        let hovered_ref = self.hovered_target.as_ref();
        let pressed_ref = self.pressed_target.as_ref();
        self.interactive.retain(|target, sp| {
            !sp.is_resting_zero() || hovered_ref == Some(target) || pressed_ref == Some(target)
        });

        // Tab bar (window hover, active pill slide, tab open/close)
        for tw in &mut self.window_hover {
            dmg.tab_bar |= tw.advance(dt, rm);
        }
        let prev_pill = match (&self.tab_pill_x, &self.tab_pill_w) {
            (Some(sx), Some(sw)) => Some((sx.value, sw.value)),
            _ => None,
        };
        let mut pill_moved = false;
        if let Some(sx) = &mut self.tab_pill_x {
            pill_moved |= sx.advance(dt, rm);
        }
        if let Some(sw) = &mut self.tab_pill_w {
            pill_moved |= sw.advance(dt, rm);
        }
        if pill_moved {
            if let (Some(bar), Some((px, pw)), Some(sx), Some(sw)) =
                (self.tab_bar_rect, prev_pill, &self.tab_pill_x, &self.tab_pill_w)
            {
                let min_x = px.min(sx.value).max(bar.x);
                let max_r = (px + pw).max(sx.value + sw.value).min(bar.x + bar.w);
                dmg.push_dirty_rect(Rect::new(min_x, bar.y, (max_r - min_x).max(1.0), bar.h));
            } else {
                dmg.tab_bar = true;
            }
        }
        for sp in self.tab_open_springs.values_mut() {
            dmg.tab_bar |= sp.advance(dt, rm);
        }
        if !self.closing_tabs.is_empty() {
            dmg.tab_bar = true;
            for ghost in &mut self.closing_tabs {
                ghost.progress.advance(dt, rm);
            }
            self.closing_tabs.retain(|g| g.progress.value > 0.02);
        }

        // Sidebar (row hover, selection highlight slide, context rings, badge pop)
        for sp in self.row_hover_springs.values_mut() {
            dmg.sidebar |= sp.advance(dt, rm);
        }
        self.row_hover_springs
            .retain(|k, sp| sp.is_animating() || sp.value > 0.001 || self.hovered_row_id.as_deref() == Some(k.as_str()));
        let prev_row_y = self.selected_row_y.as_ref().map(|s| s.value);
        if let Some(sy) = &mut self.selected_row_y
            && sy.advance(dt, rm)
        {
            if let (Some(sb), Some(py)) = (self.sidebar_rect, prev_row_y) {
                let min_y = py.min(sy.value).max(sb.y);
                let max_b = (py.max(sy.value) + crate::theme::ROW_H).min(sb.y + sb.h);
                dmg.push_dirty_rect(Rect::new(sb.x, min_y, sb.w, (max_b - min_y).max(1.0)));
            } else {
                dmg.sidebar = true;
            }
        }
        for sp in self.ring_springs.values_mut() {
            dmg.sidebar |= sp.advance(dt, rm);
        }
        for sp in self.badge_springs.values_mut() {
            dmg.sidebar |= sp.advance(dt, rm);
        }
        for sp in self.child_springs.values_mut() {
            dmg.sidebar |= sp.advance(dt, rm);
        }
        self.child_springs.retain(|_, sp| sp.is_animating());

        // Session header (Code/Ministür sliding thumb + mini context ring)
        dmg.session_header |= self.view_toggle.advance(dt, rm);
        if let Some(hr) = &mut self.header_ring_spring {
            dmg.session_header |= hr.advance(dt, rm);
        }

        // RAM warning banner
        if self.banner_visible {
            dmg.banner |= self.banner_spring.advance(dt, rm);
        }

        // Welcome screen cards & recent rows
        if self.in_welcome {
            for c in &mut self.welcome_cards {
                dmg.content |= c.advance(dt, rm);
            }
            for l in &mut self.welcome_card_lift {
                dmg.content |= l.advance(dt, rm);
            }
            for r in &mut self.welcome_rows {
                dmg.content |= r.advance(dt, rm);
            }
        }

        // Quota strip bar fills
        for tw in self.quota_bars.values_mut() {
            dmg.quota_strip |= tw.advance(dt, rm);
        }

        // Floating overlays / menus / dialogs / toast
        if self.picker_open {
            dmg.overlay |= self.picker_spring.advance(dt, rm);
        }
        if self.context_menu_open {
            dmg.overlay |= self.context_menu_spring.advance(dt, rm);
        }
        if self.mcp_open {
            dmg.overlay |= self.mcp_spring.advance(dt, rm);
        }
        if self.agy_popover_open {
            dmg.overlay |= self.agy_popover_spring.advance(dt, rm);
        }
        if self.settings_open {
            dmg.overlay |= self.settings_spring.advance(dt, rm);
        }
        if self.confirm_open {
            dmg.overlay |= self.confirm_spring.advance(dt, rm);
        }
        if self.toast_key.is_some() {
            dmg.overlay |= self.toast_spring.advance(dt, rm);
        }
        if self.gpu_prompt_open {
            dmg.overlay |= self.gpu_prompt_spring.advance(dt, rm);
        }
        if self.drop_hint_spring.advance(dt, rm) {
            dmg.content = true;
            dmg.overlay = true;
        }
        if self.ministur_reveal_spring.advance(dt, rm) {
            dmg.content = true;
        }

        dmg
    }

    /// Snapshot current animated values into `UiState` (`window_button_hover` + `motion`).
    pub fn apply_to_ui(&self, ui: &mut UiState) {
        for i in 0..3 {
            ui.window_button_hover[i] = self.window_hover[i].value().clamp(0.0, 1.0);
        }
        let m = &mut ui.motion;
        m.active_tab_pill = match (&self.tab_pill_x, &self.tab_pill_w) {
            (Some(sx), Some(sw)) => Some((sx.value, sw.value)),
            _ => None,
        };
        m.tab_anims.clear();
        for (id, sp) in &self.tab_open_springs {
            let v = sp.value.clamp(0.0, 1.0);
            if v < 0.999 {
                m.tab_anims.insert(
                    id.clone(),
                    TabAnim {
                        width_factor: 0.35 + 0.65 * v,
                        opacity: v,
                    },
                );
            }
        }
        m.closing_tabs = self
            .closing_tabs
            .iter()
            .map(|g| ClosingTabGhost {
                insert_before_index: g.insert_before_index,
                title: g.title.clone(),
                agent: g.agent,
                full_width: g.full_width,
                width_factor: g.progress.value.clamp(0.0, 1.0),
                opacity: g.progress.value.clamp(0.0, 1.0),
            })
            .collect();
        m.row_hover.clear();
        for (id, sp) in &self.row_hover_springs {
            if sp.value > 0.002 {
                m.row_hover.insert(id.clone(), sp.value.clamp(0.0, 1.0));
            }
        }
        m.selected_row_y = self.selected_row_y.as_ref().map(|s| s.value);
        m.ring_pct.clear();
        for (id, sp) in &self.ring_springs {
            m.ring_pct.insert(id.clone(), sp.value.clamp(0.0, 100.0));
        }
        m.header_ring_pct = self
            .header_ring_spring
            .as_ref()
            .map(|s| s.value.clamp(0.0, 100.0));
        m.badge_pop.clear();
        for (id, sp) in &self.badge_springs {
            m.badge_pop.insert(id.clone(), sp.value.clamp(0.0, 1.1));
        }
        m.child_enter.clear();
        for (key, sp) in &self.child_springs {
            m.child_enter.insert(key.clone(), sp.value.clamp(0.0, 1.0));
        }
        m.view_toggle_pos = Some(self.view_toggle.value.clamp(0.0, 1.0));
        m.banner_reveal = if self.banner_visible {
            self.banner_spring.value.clamp(0.0, 1.0)
        } else {
            1.0
        };
        for i in 0..4 {
            m.welcome_card_enter[i] = self.welcome_cards[i].value();
            m.welcome_card_lift[i] = self.welcome_card_lift[i].value.clamp(0.0, 1.0);
        }
        m.welcome_row_enter = self.welcome_rows.iter().map(StaggeredSpring::value).collect();
        m.quota_bar_pct.clear();
        for (k, tw) in &self.quota_bars {
            m.quota_bar_pct.insert(k.clone(), tw.value().clamp(0.0, 100.0));
        }
        m.interactive.clear();
        for (target, sp) in &self.interactive {
            let im = InteractiveMotion {
                hover: sp.hover.value.clamp(0.0, 1.0),
                press: sp.press.value.clamp(-0.08, 1.05),
            };
            if im.is_active() {
                m.interactive.insert(target.clone(), im);
            }
        }
        m.picker = if self.picker_open {
            PopupTransform::from_progress(self.picker_spring.value)
        } else {
            PopupTransform::SETTLED
        };
        m.context_menu = if self.context_menu_open {
            PopupTransform::from_progress(self.context_menu_spring.value)
        } else {
            PopupTransform::SETTLED
        };
        m.mcp_panel = if self.mcp_open {
            PopupTransform::from_progress(self.mcp_spring.value)
        } else {
            PopupTransform::SETTLED
        };
        m.agy_popover = if self.agy_popover_open {
            PopupTransform::from_progress(self.agy_popover_spring.value)
        } else {
            PopupTransform::SETTLED
        };
        m.settings_panel = if self.settings_open {
            PopupTransform::from_progress(self.settings_spring.value)
        } else {
            PopupTransform::SETTLED
        };
        m.confirm = if self.confirm_open {
            PopupTransform::from_progress(self.confirm_spring.value)
        } else {
            PopupTransform::SETTLED
        };
        m.toast = if self.toast_key.is_some() {
            PopupTransform::from_progress(self.toast_spring.value)
        } else {
            PopupTransform::SETTLED
        };
        m.gpu_prompt = if self.gpu_prompt_open {
            PopupTransform::from_progress(self.gpu_prompt_spring.value)
        } else {
            PopupTransform::SETTLED
        };
        m.drop_hint = if self.drop_hover || self.drop_hint_spring.value > 0.005 {
            Some(self.drop_hint_spring.value.clamp(0.0, 1.0))
        } else {
            None
        };
        m.ministur_stream_reveal = self.ministur_reveal_spring.value.clamp(0.0, 1.0);
    }
}

fn mark_target_region(target: &HitTarget, dmg: &mut MotionDamage) {
    match target {
        HitTarget::Tab(_)
        | HitTarget::TabClose(_)
        | HitTarget::NewTab
        | HitTarget::WindowMinimize
        | HitTarget::WindowMaximize
        | HitTarget::WindowClose
        | HitTarget::TitleDrag => dmg.tab_bar = true,
        HitTarget::NewSession
        | HitTarget::FeatureEntry(_)
        | HitTarget::SearchBox
        | HitTarget::SessionRow(_)
        | HitTarget::SessionRowMenu(_)
        | HitTarget::AttentionStrip
        | HitTarget::Settings => dmg.sidebar = true,
        HitTarget::ThemeToggle(_) | HitTarget::McpButton => dmg.session_header = true,
        HitTarget::BannerPrimary | HitTarget::BannerSecondary => dmg.banner = true,
        HitTarget::QuotaProvider(_) | HitTarget::QuotaChip(_) => dmg.quota_strip = true,
        HitTarget::WelcomeStart
        | HitTarget::WelcomeAgent(_)
        | HitTarget::WelcomeResume(_)
        | HitTarget::RestartSession
        | HitTarget::Terminal
        | HitTarget::MinisturSend
        | HitTarget::MinisturToolToggle(_)
        | HitTarget::MinisturApproveAllow
        | HitTarget::MinisturApproveAlways
        | HitTarget::MinisturApproveDeny
        | HitTarget::MinisturMascot
        | HitTarget::MinisturAttachmentRemove(_)
        | HitTarget::TerminalScrollBottom
        | HitTarget::ScrollTrack
        | HitTarget::ScrollThumb => dmg.content = true,
        HitTarget::McpPanel
        | HitTarget::McpServerToggle(_)
        | HitTarget::McpSave
        | HitTarget::McpCancel
        | HitTarget::SettingsPanel
        | HitTarget::SettingsClose
        | HitTarget::SettingsViewMode(_)
        | HitTarget::SettingsColorTheme(_)
        | HitTarget::SettingsRamStep(_)
        | HitTarget::SettingsToggleRestore
        | HitTarget::SettingsToggleFinishSound
        | HitTarget::SettingsRemoteToggle
        | HitTarget::SettingsRemoteAction
        | HitTarget::SettingsFontStep(_)
        | HitTarget::SettingsToggleClaudeStatus
        | HitTarget::SettingsToggleClaudeProbe
        | HitTarget::SettingsToggleAgyAutoRefresh
        | HitTarget::SettingsQuotaDisplayMode(_)
        | HitTarget::SettingsToggleMascots
        | HitTarget::SettingsScrollSpeedStep(_)
        | HitTarget::SettingsTool(_)
        | HitTarget::QuotaPopover
        | HitTarget::PickerAgent(_)
        | HitTarget::PickerFolder
        | HitTarget::PickerBrowse
        | HitTarget::PickerRecent(_)
        | HitTarget::PickerStart
        | HitTarget::PickerCancel
        | HitTarget::ContextMenuOpenTab(_)
        | HitTarget::ContextMenuRestart(_)
        | HitTarget::ContextMenuClose(_)
        | HitTarget::ConfirmOk
        | HitTarget::ConfirmCancel
        | HitTarget::Toast
        | HitTarget::None => dmg.overlay = true,
    }
}

fn sync_popup(was_open: &mut bool, now_open: bool, spring: &mut SpringState, reduced_motion: bool) {
    if now_open != *was_open {
        *was_open = now_open;
        if now_open {
            if reduced_motion {
                spring.snap(1.0);
            } else {
                *spring = SpringState::new(0.0, 1.0, SpringSpec::GENTLE_OVERSHOOT);
            }
        } else {
            spring.snap(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::child_row_key;

    #[test]
    fn delegated_child_rows_slide_in_and_settle() {
        let mut ui = crate::sample::ui_state_code();
        let child = ui
            .sessions
            .iter_mut()
            .find(|s| !s.children.is_empty())
            .expect("sample has a session with a child")
            .children
            .pop()
            .expect("child");
        let parent_id = ui
            .sessions
            .iter()
            .find(|s| s.title.starts_with("fix/tasklist"))
            .map(|s| s.id.clone())
            .unwrap_or_else(|| ui.sessions[0].id.clone());
        let mut ctrl = UiMotionController::new(false);
        ctrl.sync_targets(&ui);
        // A new delegated child appears: it must start closed and animate open.
        let key = child_row_key(&parent_id, &child);
        ui.sessions
            .iter_mut()
            .find(|s| s.id == parent_id)
            .unwrap()
            .children
            .push(child);
        ctrl.sync_targets(&ui);
        assert!(ctrl.is_animating());
        ctrl.apply_to_ui(&mut ui);
        let start = ui.motion.child_enter.get(&key).copied().expect("entering child");
        assert!(start < 0.2, "starts nearly closed, got {start}");
        let mut last = start;
        for _ in 0..90 {
            let dmg = ctrl.advance(0.016);
            ctrl.apply_to_ui(&mut ui);
            if let Some(v) = ui.motion.child_enter.get(&key) {
                assert!(*v + 0.001 >= last, "monotonic, no overshoot");
                assert!(*v <= 1.0);
                last = *v;
                assert!(dmg.sidebar || *v >= 0.99);
            }
        }
        assert!(!ctrl.is_animating(), "settles with zero idle cost");
        assert!(!ui.motion.child_enter.contains_key(&key));
        // Reduced motion: no entrance animation at all.
        let mut rm = UiMotionController::new(true);
        rm.sync_targets(&ui);
        assert!(!rm.is_animating());
    }

    use super::*;

    #[test]
    fn critically_damped_spring_converges_without_overshoot_and_stops_requesting_frames() {
        let mut sp = SpringState::new(0.0, 1.0, SpringSpec::CRITICALLY_DAMPED);
        let mut max_val = 0.0_f32;
        let mut steps = 0;
        while sp.is_animating() && steps < 200 {
            sp.advance(1.0 / 60.0, false);
            max_val = max_val.max(sp.value);
            steps += 1;
        }
        assert!(!sp.is_animating(), "spring must settle cleanly");
        assert_eq!(sp.value, 1.0);
        assert_eq!(sp.velocity, 0.0);
        assert!(
            max_val <= 1.0005,
            "critically damped spring must not overshoot: max={max_val}"
        );
        // Must not request further frames once settled.
        assert!(!sp.advance(1.0 / 60.0, false));
    }

    #[test]
    fn gentle_overshoot_spring_respects_subtle_overshoot_bound() {
        let mut sp = SpringState::new(0.0, 1.0, SpringSpec::GENTLE_OVERSHOOT);
        let mut max_val = 0.0_f32;
        for _ in 0..200 {
            sp.advance(1.0 / 120.0, false);
            max_val = max_val.max(sp.value);
        }
        assert!(!sp.is_animating());
        assert_eq!(sp.value, 1.0);
        // Underdamped zeta=0.80 analytical peak overshoot is exp(-pi*0.8/0.6) ≈ 1.52%
        assert!(
            max_val > 1.005 && max_val < 1.03,
            "expected gentle 0.5%..3% overshoot, got {max_val}"
        );
    }

    #[test]
    fn spring_retarget_preserves_velocity_continuity() {
        let mut sp = SpringState::new(0.0, 100.0, SpringSpec::PIXEL_SLIDE);
        // Advance 40 ms so spring has built strong positive velocity.
        sp.advance(0.040, false);
        let pos_before = sp.value;
        let vel_before = sp.velocity;
        assert!(vel_before > 500.0, "expected strong velocity, got {vel_before}");

        // Interrupt mid-flight and reverse target back to 0.
        sp.set_target(0.0);
        assert_eq!(sp.value, pos_before);
        assert_eq!(sp.velocity, vel_before, "velocity must be preserved on retarget");

        // Next tiny 1 ms step continues moving slightly forward by inertia before reversing smoothly!
        sp.advance(0.001, false);
        assert!(
            sp.value > pos_before,
            "inertia should carry slightly forward before turning around"
        );
        // Eventually settles cleanly at 0.0.
        for _ in 0..120 {
            sp.advance(1.0 / 60.0, false);
        }
        assert!(!sp.is_animating());
        assert_eq!(sp.value, 0.0);
    }

    #[test]
    fn spring_integration_is_dt_independent() {
        for spec in [SpringSpec::CRITICALLY_DAMPED, SpringSpec::GENTLE_OVERSHOOT] {
            let mut fine = SpringState::new(0.0, 1.0, spec);
            for _ in 0..120 {
                fine.advance(0.001, false); // 120 ms in 1 ms steps
            }
            let mut coarse = SpringState::new(0.0, 1.0, spec);
            for _ in 0..4 {
                coarse.advance(0.030, false); // 120 ms in 30 ms steps
            }
            let mut single = SpringState::new(0.0, 1.0, spec);
            single.advance(0.120, false); // 120 ms in 1 step

            assert!(
                (fine.value - coarse.value).abs() < 1e-4,
                "fine={} coarse={}",
                fine.value,
                coarse.value
            );
            assert!(
                (fine.value - single.value).abs() < 1e-4,
                "fine={} single={}",
                fine.value,
                single.value
            );
            assert!(
                (fine.velocity - single.velocity).abs() < 1e-3,
                "vel fine={} single={}",
                fine.velocity,
                single.velocity
            );
        }
    }

    #[test]
    fn reduced_motion_snaps_immediately_and_requests_zero_frames() {
        let mut sp = SpringState::new(0.0, 1.0, SpringSpec::GENTLE_OVERSHOOT);
        assert!(sp.advance(0.001, true));
        assert_eq!(sp.value, 1.0);
        assert_eq!(sp.velocity, 0.0);
        assert!(!sp.is_animating());
        assert!(!sp.advance(0.016, true));

        let mut ctrl = UiMotionController::new(true);
        let mut ui = UiState::default();
        ui.picker.open = true;
        ui.view_mode = ViewMode::Ministur;
        ctrl.sync_targets(&ui);
        assert!(!ctrl.is_animating(), "reduced motion must not animate");
        let dmg = ctrl.advance(0.016);
        assert!(!dmg.any(), "settled reduced motion must emit zero damage");
        ctrl.apply_to_ui(&mut ui);
        assert_eq!(ui.motion.view_toggle_pos, Some(1.0));
        assert_eq!(ui.motion.picker, PopupTransform::SETTLED);
    }

    #[test]
    fn cubic_bezier_and_tween_behave_monotonically_and_settle() {
        assert_eq!(CubicBezier::EASE_OUT.sample(0.0), 0.0);
        assert_eq!(CubicBezier::EASE_OUT.sample(1.0), 1.0);
        // Ease-out starts fast: at t=0.25, output should be well above 0.5
        assert!(CubicBezier::EASE_OUT.sample(0.25) > 0.55);

        let mut tw = Tween::new(0.0, 80.0, DURATION_MEDIUM, CubicBezier::EASE_OUT);
        assert!(tw.is_animating());
        tw.advance(DURATION_MEDIUM * 0.5, false);
        assert!(tw.value() > 50.0 && tw.value() < 80.0);
        tw.advance(DURATION_MEDIUM, false);
        assert!(!tw.is_animating());
        assert_eq!(tw.value(), 80.0);
        assert!(!tw.advance(0.016, false));
    }

    #[test]
    fn controller_reports_regional_damage_without_touching_terminal_for_chrome_animations() {
        let mut ctrl = UiMotionController::new(false);
        let mut ui = crate::sample::ui_state_code();
        ctrl.sync_targets(&ui);
        // Settle initial quota bar fills
        for _ in 0..40 {
            ctrl.advance(0.016);
        }
        assert!(!ctrl.is_animating());

        // Trigger ONLY view toggle + window hover + sidebar row hover
        ui.view_mode = ViewMode::Ministur;
        ctrl.sync_targets(&ui);
        ctrl.set_window_hover(Some(2));
        ctrl.set_row_hover(Some("s-tasklist".into()));
        assert!(ctrl.is_animating());

        let dmg = ctrl.advance(0.016);
        assert!(dmg.tab_bar);
        assert!(dmg.sidebar);
        assert!(dmg.session_header);
        assert!(
            !dmg.touches_terminal(),
            "chrome-only animation must NOT damage terminal content"
        );

        // Advance until everything settles -> zero damage, zero frames requested.
        for _ in 0..60 {
            ctrl.advance(0.016);
        }
        assert!(!ctrl.is_animating());
        assert!(!ctrl.advance(0.016).any());
    }

    #[test]
    fn interactive_hover_enter_exit_velocity_continuity_press_cursor_left_and_bounded_cost() {
        let mut ctrl = UiMotionController::new(false);
        let mut ui = crate::sample::ui_state_code();
        ui.picker.open = true;
        ctrl.sync_targets(&ui);
        for _ in 0..80 {
            ctrl.advance(0.016);
        }
        assert!(!ctrl.is_animating());

        let btn_rect = Rect::new(820.0, 620.0, 104.0, 36.0);
        // 1. Hover enter 0 -> mid-flight
        assert!(ctrl.set_pointer_hover(Some(HitTarget::PickerStart), Some(btn_rect), &ui));
        assert!(ctrl.is_animating());
        let dmg1 = ctrl.advance(0.032);
        assert_eq!(
            dmg1.dirty_rects().len(),
            1,
            "single control hover should emit ONLY that element's damage rect"
        );
        assert!(
            !dmg1.touches_terminal(),
            "element-only hover rect must not force terminal full damage"
        );
        ctrl.apply_to_ui(&mut ui);
        let mid_hover = ui.motion.interaction(&HitTarget::PickerStart).hover;
        assert!(mid_hover > 0.15 && mid_hover < 0.92, "mid_hover={mid_hover}");

        // 2. Interrupt mid-flight back to 0 (verify velocity continuity: inertia carries slightly forward on 1ms step)
        let prev_val = ctrl.interactive.get(&HitTarget::PickerStart).unwrap().hover.value;
        let prev_vel = ctrl.interactive.get(&HitTarget::PickerStart).unwrap().hover.velocity;
        assert!(prev_vel > 1.0, "expected positive hover velocity, got {prev_vel}");
        assert!(ctrl.set_pointer_hover(None, None, &ui));
        let vel_after_retarget = ctrl.interactive.get(&HitTarget::PickerStart).unwrap().hover.velocity;
        assert_eq!(vel_after_retarget, prev_vel, "velocity must be preserved on mid-flight exit");
        ctrl.advance(0.001);
        let after_1ms = ctrl.interactive.get(&HitTarget::PickerStart).unwrap().hover.value;
        assert!(after_1ms > prev_val, "inertia should keep hover smooth without kink");

        // Settle completely -> pruned from map & zero idle frames
        for _ in 0..40 {
            ctrl.advance(0.016);
        }
        assert!(!ctrl.is_animating());
        assert_eq!(ctrl.active_interactive_count(), 0);

        // 3. Hover + Press + Release rebound + CursorLeft decay
        ctrl.set_pointer_hover(Some(HitTarget::PickerStart), Some(btn_rect), &ui);
        ctrl.set_pointer_pressed(Some(HitTarget::PickerStart), Some(btn_rect), &ui);
        for _ in 0..30 {
            ctrl.advance(0.016);
        }
        ctrl.apply_to_ui(&mut ui);
        let im = ui.motion.interaction(&HitTarget::PickerStart);
        assert!((im.hover - 1.0).abs() < 0.01);
        assert!((im.press - 1.0).abs() < 0.01);

        // Release press -> returns to 0 while hover stays 1
        ctrl.set_pointer_pressed(None, None, &ui);
        for _ in 0..30 {
            ctrl.advance(0.016);
        }
        ctrl.apply_to_ui(&mut ui);
        let im_rel = ui.motion.interaction(&HitTarget::PickerStart);
        assert!((im_rel.hover - 1.0).abs() < 0.01);
        assert!(im_rel.press.abs() < 0.01);

        // CursorLeft fades hover cleanly to 0
        assert!(ctrl.clear_pointer(&ui));
        assert!(ctrl.is_animating());
        for _ in 0..40 {
            ctrl.advance(0.016);
        }
        assert!(!ctrl.is_animating());
        assert_eq!(ctrl.active_interactive_count(), 0);

        // 4. Disabled controls NEVER get hover or press
        ui.settings_panel = Some(crate::SettingsPanelData {
            view_mode: ViewMode::Code,
            color_theme: ColorTheme::Nane,
            ram_threshold_label: "1 GB".into(),
            can_decrease_ram: false,
            can_increase_ram: true,
            restore_sessions: true,
            font_scale_pct: 140,
            can_decrease_font: true,
            can_increase_font: false,
            claude_status_enabled: true,
            claude_probe_without_message: true,
            agy_auto_refresh: true,
            quota_display_mode: crate::QuotaDisplayMode::Used,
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
        assert!(!ctrl.set_pointer_hover(Some(HitTarget::SettingsRamStep(-1)), Some(btn_rect), &ui));
        assert!(!ctrl.set_pointer_pressed(Some(HitTarget::SettingsFontStep(1)), Some(btn_rect), &ui));
        assert!(!ctrl.is_animating());

        // 5. Reduced motion snaps immediately and requests zero frames
        let mut rm_ctrl = UiMotionController::new(true);
        rm_ctrl.sync_targets(&ui);
        assert!(rm_ctrl.set_pointer_hover(Some(HitTarget::PickerStart), Some(btn_rect), &ui));
        assert!(!rm_ctrl.is_animating());
        rm_ctrl.apply_to_ui(&mut ui);
        assert_eq!(ui.motion.interaction(&HitTarget::PickerStart).hover, 1.0);

        // 6. Bounded cost across 200 sequential hovered items: settled items are pruned immediately
        for i in 0..200 {
            let sid = format!("s-{i}");
            ctrl.set_pointer_hover(Some(HitTarget::SessionRow(sid)), Some(btn_rect), &ui);
            ctrl.advance(0.050);
            assert!(
                ctrl.active_interactive_count() <= 8,
                "active interactive springs grew unbounded: {}",
                ctrl.active_interactive_count()
            );
        }
        ctrl.clear_pointer(&ui);
        for _ in 0..50 {
            ctrl.advance(0.016);
        }
        assert_eq!(ctrl.active_interactive_count(), 0);
        assert!(!ctrl.is_animating());
    }

    #[test]
    fn all_interactive_hit_targets_are_covered_by_hover_system() {
        let mut ui = crate::sample::ui_state_code();
        ui.settings_panel = Some(crate::SettingsPanelData {
            view_mode: ViewMode::Code,
            color_theme: ColorTheme::Nane,
            ram_threshold_label: "1,5 GB".into(),
            can_decrease_ram: true,
            can_increase_ram: true,
            restore_sessions: true,
            font_scale_pct: 100,
            can_decrease_font: true,
            can_increase_font: true,
            claude_status_enabled: true,
            claude_probe_without_message: true,
            agy_auto_refresh: true,
            quota_display_mode: crate::QuotaDisplayMode::Used,
            ministur_mascots: false,
            scroll_speed_label: "1×".into(),
            can_decrease_scroll_speed: true,
            can_increase_scroll_speed: true,
            tools_installed: [true; 3],
            finish_sound: true,
            remote_enabled: false,
            remote_status: String::new(),
            remote_action: "Eşleştir".into(),
        });

        let samples = HitTarget::all_variant_samples();
        let mut interactive_count = 0usize;
        let mut non_interactive_count = 0usize;

        for target in samples {
            let mut ctrl = UiMotionController::new(false);
            ctrl.sync_targets(&ui);
            for _ in 0..80 {
                ctrl.advance(0.016);
            }
            let r = Rect::new(100.0, 100.0, 80.0, 32.0);
            ctrl.set_pointer_hover(Some(target.clone()), Some(r), &ui);
            for _ in 0..12 {
                ctrl.advance(0.016);
            }
            ctrl.apply_to_ui(&mut ui);
            let h = ui.motion.interaction(&target).hover;

            if target.is_hoverable() {
                interactive_count += 1;
                assert!(
                    h > 0.85,
                    "interactive HitTarget::{target:?} must reach hover > 0.85, got {h}"
                );
                ctrl.clear_pointer(&ui);
                for _ in 0..40 {
                    ctrl.advance(0.016);
                }
                ctrl.apply_to_ui(&mut ui);
                assert!(
                    ui.motion.interaction(&target).hover < 0.01,
                    "interactive HitTarget::{target:?} must decay cleanly on CursorLeft"
                );
            } else {
                non_interactive_count += 1;
                assert_eq!(
                    h, 0.0,
                    "non-interactive HitTarget::{target:?} must not animate hover"
                );
            }
        }
        assert!(interactive_count >= 40, "expected >= 40 interactive HitTarget variants, got {interactive_count}");
        assert_eq!(non_interactive_count, 7);
    }

    #[test]
    fn ministur_empty_to_messages_smooth_reveal_and_settle() {
        use crate::render::MainContent;
        use crate::sample::{MinisturBlock, MinisturData, MinisturEmptyState};

        let mut ui = crate::sample::ui_state_code();
        ui.view_mode = ViewMode::Ministur;
        ui.content = MainContent::Ministur(MinisturData {
            session_meta: None,
            notices: Vec::new(),
            empty_state: Some(MinisturEmptyState {
                agent: AgentKind::Claude,
                agent_label: "Claude Code".into(),
                model: Some("Opus 4.6".into()),
                folder: Some(r"C:\projeler\miny".into()),
            }),
            blocks: Vec::new(),
            placeholder: "Mesajınızı yazın…".into(),
            composer_text: None,
            composer_cursor: None,
            composer_selection: None,
            attachments: Vec::new(),
            chips: Vec::new(),
            send_label: "Gönder".into(),
            scroll_offset: 0.0,
            mascot_agent: None,
            mascot_mood: crate::mascots::MascotMood::Idle,
        });

        let mut ctrl = UiMotionController::new(false);
        ctrl.sync_targets(&ui);
        for _ in 0..80 {
            ctrl.advance(0.016);
        }
        assert!(!ctrl.is_animating(), "settled empty Ministür must not animate");

        // First real message arrives -> triggers smooth reveal transition (0.0 -> 1.0)
        if let MainContent::Ministur(data) = &mut ui.content {
            data.empty_state = None;
            data.blocks.push(MinisturBlock::UserBubble("Merhaba".into()));
        }
        ctrl.sync_targets(&ui);
        ctrl.apply_to_ui(&mut ui);
        assert!(ctrl.is_animating(), "transition to first message must animate");
        assert!(ui.motion.ministur_stream_reveal < 0.05);

        let mut saw_mid = false;
        for _ in 0..60 {
            ctrl.advance(0.016);
            ctrl.apply_to_ui(&mut ui);
            if ui.motion.ministur_stream_reveal > 0.2 && ui.motion.ministur_stream_reveal < 0.9 {
                saw_mid = true;
            }
        }
        assert!(saw_mid, "reveal transition must pass smoothly through mid-values");
        assert!(
            (ui.motion.ministur_stream_reveal - 1.0).abs() < 0.01,
            "reveal must settle to 1.0"
        );
        assert!(!ctrl.is_animating(), "settled stream must stop requesting frames");

        // Reduced motion snaps immediately
        let mut rm = UiMotionController::new(true);
        if let MainContent::Ministur(data) = &mut ui.content {
            data.blocks.clear();
            data.empty_state = Some(MinisturEmptyState {
                agent: AgentKind::Claude,
                agent_label: "Claude Code".into(),
                model: None,
                folder: None,
            });
        }
        rm.sync_targets(&ui);
        if let MainContent::Ministur(data) = &mut ui.content {
            data.empty_state = None;
            data.blocks.push(MinisturBlock::UserBubble("Merhaba".into()));
        }
        rm.sync_targets(&ui);
        rm.apply_to_ui(&mut ui);
        assert!(!rm.is_animating());
        assert_eq!(ui.motion.ministur_stream_reveal, 1.0);
    }
}
