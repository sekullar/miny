//! Pixel-geometric agent mascots rendered cleanly with `ade-core` primitives.
//!
//! Design notes:
//! - Three original 16x16 pixel-grid companions (`Claude` warm terracotta pixel creature tribute,
//!   `Codex` retro CRT-headed robot, `agy` Twin-Arch geometric companion with orbiting twin node).
//! - Zero hardcoded `Rgba`: every color derives from [`Theme`] tokens so mascots stay crisp and
//!   legible across all 6 themes (including `Beyaz` light and `Siyah` OLED black).
//! - Crisp pixel alignment at 40–64 px logical size on both 1x and 2x DPI.
//! - Six expressive, restrained states (`Idle`, `Thinking`, `Working`, `WaitingApproval`,
//!   `Error`, `Finished`) driven by low-frequency discrete frames (idle blinks once every ~4.5s
//!   with zero continuous 60fps polling; static under reduced motion).

use std::time::Duration;

use ade_core::{Command, CpuPainter, DisplayList, FontFamily, Radii, Rect, Rgba, TextAlign, Weight};

use crate::motion::lerp_rgba;
use crate::primitives::{draw_text_centered, fill_rect, fill_rect_stroked};
use crate::state::AgentKind;
use crate::theme::{ColorMode, FONT_SMALL, R_CARD, Theme, with_alpha};

/// Behavioral mood of the active session's mascot inside Ministür.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MascotMood {
    /// Calm resting pose; rare discrete blink/breath (~every 4.5 s).
    #[default]
    Idle,
    /// Looking around with subtle 3-dot indicator.
    Thinking,
    /// Coding / tool execution pose with subtle typing cadence.
    Working,
    /// Attentive slight hop + crisp `?` indicator synchronized with approval prompts.
    WaitingApproval,
    /// Drooped posture + `x x` eyes + subtle horizontal shake.
    Error,
    /// Restrained celebration (raised arms + quiet check pip).
    Finished,
}

impl MascotMood {
    pub const ALL: [MascotMood; 6] = [
        MascotMood::Idle,
        MascotMood::Thinking,
        MascotMood::Working,
        MascotMood::WaitingApproval,
        MascotMood::Error,
        MascotMood::Finished,
    ];

    /// Concise Turkish state caption shown quietly below the mascot.
    pub const fn label_tr(self) -> &'static str {
        match self {
            MascotMood::Idle => "Boşta",
            MascotMood::Thinking => "Düşünüyor",
            MascotMood::Working => "Çalışıyor",
            MascotMood::WaitingApproval => "Onay bekliyor",
            MascotMood::Error => "Hata",
            MascotMood::Finished => "Bitti",
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            MascotMood::Idle => "idle",
            MascotMood::Thinking => "thinking",
            MascotMood::Working => "working",
            MascotMood::WaitingApproval => "waiting",
            MascotMood::Error => "error",
            MascotMood::Finished => "finished",
        }
    }
}

/// Low-frequency discrete mascot animation timing (in seconds).
/// Idle sleeps ~4.5s between brief 180ms blinks -> practically 0% CPU.
pub const MASCOT_IDLE_SLEEP_SECS: f32 = 4.5;
pub const MASCOT_IDLE_BLINK_SECS: f32 = 0.18;
pub const MASCOT_ACTIVE_STEP_SECS: f32 = 0.42;

/// Upper frame interval when a roaming mascot is actively walking or hopping (30 fps cap).
pub const MASCOT_FRAME_INTERVAL_MS: u64 = 33;
/// Idle duration after which a calm roaming mascot curls up to sleep (≈ 0 frames / 0% CPU).
pub const MASCOT_SLEEP_AFTER_SECS: f32 = 18.0;
/// Dedicated bottom promenade strip height reserved inside Ministür when mascots are enabled
/// so roaming mascots NEVER overlap conversation text blocks.
pub const MASCOT_STAGE_H: f32 = 40.0;
/// Logical sprite size on the roaming stage.
pub const MASCOT_STAGE_SPRITE_SIZE: f32 = 32.0;

/// Autonomous behavior state of a roaming Ministür mascot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MascotBehavior {
    /// Standing calmly between strolls (0 frames while pausing).
    #[default]
    Pausing,
    /// Strolling horizontally along the safe promenade strip with walking stride frames.
    Walking,
    /// Curiously exploring / sniffing around while the agent is thinking.
    Sniffing,
    /// Settled at mini keyboard while the agent is coding / executing tools.
    Typing,
    /// Moved to the right-front and hopping gently while waiting for user approval.
    AttentionHop,
    /// Cheerful hop + heart spark when clicked/petted by the user.
    Petted,
    /// Curled up sleeping after prolonged idle (0 frames / ~0% CPU until woken).
    Sleeping,
}

/// Read-only physical pose snapshot passed into `ade-ui` rendering and hit-testing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MascotPose {
    /// Normalized horizontal position across the promenade strip (`0.0..=1.0`).
    pub x_norm: f32,
    /// Vertical hop displacement in logical pixels (`<= 0.0` when airborne).
    pub hop_y: f32,
    /// Horizontal orientation (`true` = facing left).
    pub facing_left: bool,
    /// Stride animation frame (`0..4`; `0` = standing).
    pub walk_frame: u8,
    /// Active behavioral state.
    pub behavior: MascotBehavior,
}

impl Default for MascotPose {
    fn default() -> Self {
        Self {
            x_norm: 0.88,
            hop_y: 0.0,
            facing_left: false,
            walk_frame: 0,
            behavior: MascotBehavior::Pausing,
        }
    }
}

/// Pure, time-injectable autonomous roaming + physics controller for the active Ministür mascot.
#[derive(Debug, Clone)]
pub struct MascotWalker {
    x_norm: f32,
    vx_norm: f32,
    target_x: f32,
    hop_y: f32,
    hop_vy: f32,
    facing_left: bool,
    walk_accum: f32,
    walk_frame: u8,
    behavior: MascotBehavior,
    mood: MascotMood,
    idle_elapsed: f32,
    state_timer: f32,
    pet_timer: f32,
    rng: u32,
}

impl Default for MascotWalker {
    fn default() -> Self {
        Self::new()
    }
}

impl MascotWalker {
    pub fn new() -> Self {
        Self {
            x_norm: 0.86,
            vx_norm: 0.0,
            target_x: 0.86,
            hop_y: 0.0,
            hop_vy: 0.0,
            facing_left: false,
            walk_accum: 0.0,
            walk_frame: 0,
            behavior: MascotBehavior::Pausing,
            mood: MascotMood::Idle,
            idle_elapsed: 0.0,
            state_timer: 2.4,
            pet_timer: 0.0,
            rng: 0x5EED_CAFE,
        }
    }

    pub fn pose(&self) -> MascotPose {
        MascotPose {
            x_norm: self.x_norm.clamp(0.03, 0.97),
            hop_y: self.hop_y.clamp(-24.0, 0.0),
            facing_left: self.facing_left,
            walk_frame: self.walk_frame,
            behavior: self.behavior,
        }
    }

    pub fn behavior(&self) -> MascotBehavior {
        self.behavior
    }

    /// True ONLY when continuous 30 fps frames are needed (moving, hopping, petted).
    pub fn is_actively_moving(&self) -> bool {
        self.behavior == MascotBehavior::Walking
            || self.behavior == MascotBehavior::Petted
            || self.hop_y < -0.25
            || self.hop_vy.abs() > 1.0
            || (self.x_norm - self.target_x).abs() > 0.008
    }

    /// Next wakeup delay (`None` when sleeping or under reduced motion -> 0% idle CPU!).
    pub fn next_step_delay(&self, reduced_motion: bool) -> Option<Duration> {
        if reduced_motion || self.behavior == MascotBehavior::Sleeping {
            return None;
        }
        if self.is_actively_moving() {
            return Some(Duration::from_millis(MASCOT_FRAME_INTERVAL_MS));
        }
        match self.behavior {
            MascotBehavior::AttentionHop => Some(Duration::from_millis(260)),
            MascotBehavior::Typing | MascotBehavior::Sniffing => Some(Duration::from_millis(380)),
            MascotBehavior::Pausing => {
                let wait = self.state_timer.clamp(0.5, 5.0);
                Some(Duration::from_secs_f32(wait))
            }
            MascotBehavior::Walking | MascotBehavior::Petted => {
                Some(Duration::from_millis(MASCOT_FRAME_INTERVAL_MS))
            }
            MascotBehavior::Sleeping => None,
        }
    }

    fn next_rand_unit(&mut self) -> f32 {
        // Deterministic fast LCG (zero external dependencies)
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((self.rng >> 8) as f32) / ((1u32 << 24) as f32)
    }

    fn pick_roam_target(&mut self, min_x: f32, max_x: f32) -> f32 {
        for _ in 0..4 {
            let cand = min_x + self.next_rand_unit() * (max_x - min_x);
            if (cand - self.x_norm).abs() >= 0.16 {
                return cand.clamp(min_x, max_x);
            }
        }
        if self.x_norm > 0.5 {
            min_x + 0.12
        } else {
            max_x - 0.12
        }
    }

    /// Synchronize behavioral goals with the session's live [`MascotMood`].
    pub fn set_mood(&mut self, mood: MascotMood) {
        if mood == self.mood {
            return;
        }
        self.mood = mood;
        if self.behavior == MascotBehavior::Petted && self.pet_timer > 0.0 {
            return;
        }
        match mood {
            MascotMood::Thinking => {
                self.idle_elapsed = 0.0;
                self.target_x = self.pick_roam_target(0.14, 0.86);
                self.behavior = MascotBehavior::Walking;
                self.state_timer = 1.6;
            }
            MascotMood::Working => {
                self.idle_elapsed = 0.0;
                self.target_x = 0.78;
                self.behavior = if (self.x_norm - self.target_x).abs() > 0.02 {
                    MascotBehavior::Walking
                } else {
                    MascotBehavior::Typing
                };
                self.state_timer = 0.4;
            }
            MascotMood::WaitingApproval => {
                self.idle_elapsed = 0.0;
                self.target_x = 0.90;
                self.behavior = if (self.x_norm - self.target_x).abs() > 0.02 {
                    MascotBehavior::Walking
                } else {
                    MascotBehavior::AttentionHop
                };
                if self.hop_y >= -0.1 {
                    self.hop_vy = -145.0;
                }
                self.state_timer = 0.9;
            }
            MascotMood::Error => {
                self.idle_elapsed = 0.0;
                self.target_x = self.x_norm;
                self.vx_norm = 0.0;
                self.hop_vy = -95.0;
                self.behavior = MascotBehavior::Pausing;
                self.state_timer = 2.5;
            }
            MascotMood::Finished => {
                self.idle_elapsed = 0.0;
                self.target_x = self.x_norm;
                self.vx_norm = 0.0;
                self.hop_vy = -165.0;
                self.behavior = MascotBehavior::Pausing;
                self.state_timer = 2.8;
            }
            MascotMood::Idle => {
                self.idle_elapsed = 0.0;
                if self.behavior == MascotBehavior::Typing
                    || self.behavior == MascotBehavior::AttentionHop
                    || self.behavior == MascotBehavior::Sniffing
                {
                    self.behavior = MascotBehavior::Pausing;
                    self.state_timer = 2.2;
                }
            }
        }
    }

    /// Trigger an immediate joyful hop + petting reaction (wakes a sleeping mascot).
    pub fn trigger_pet(&mut self) {
        self.idle_elapsed = 0.0;
        self.behavior = MascotBehavior::Petted;
        self.pet_timer = 0.85;
        self.hop_vy = -180.0;
        self.target_x = self.x_norm;
        self.vx_norm = 0.0;
    }

    /// Force the mascot directly into its calm sleeping state (used in headless CPU tests).
    pub fn enter_sleep(&mut self) {
        self.mood = MascotMood::Idle;
        self.behavior = MascotBehavior::Sleeping;
        self.vx_norm = 0.0;
        self.hop_y = 0.0;
        self.hop_vy = 0.0;
        self.walk_frame = 0;
        self.target_x = self.x_norm;
        self.idle_elapsed = MASCOT_SLEEP_AFTER_SECS;
    }

    /// Force an active stroll across the stage (used in headless roaming benchmarks/previews).
    pub fn start_stroll(&mut self) {
        self.idle_elapsed = 0.0;
        self.target_x = self.pick_roam_target(0.10, 0.90);
        self.behavior = MascotBehavior::Walking;
    }

    /// Advance physics & autonomous behavior by `dt` seconds. Returns `true` if visuals changed.
    pub fn step(&mut self, dt_raw: f32, reduced_motion: bool) -> bool {
        if reduced_motion {
            let changed = (self.x_norm - 0.88).abs() > 0.001
                || self.hop_y.abs() > 0.01
                || self.walk_frame != 0
                || self.behavior != MascotBehavior::Pausing;
            self.x_norm = 0.88;
            self.target_x = 0.88;
            self.vx_norm = 0.0;
            self.hop_y = 0.0;
            self.hop_vy = 0.0;
            self.walk_frame = 0;
            self.facing_left = false;
            self.behavior = MascotBehavior::Pausing;
            return changed;
        }

        if self.behavior == MascotBehavior::Sleeping {
            return false;
        }

        let dt = dt_raw.clamp(0.0, 5.0);
        let prev_pose = self.pose();

        if self.mood == MascotMood::Idle && self.behavior != MascotBehavior::Petted {
            self.idle_elapsed += dt;
            if self.idle_elapsed >= MASCOT_SLEEP_AFTER_SECS && self.hop_y >= -0.1 {
                self.enter_sleep();
                return true;
            }
        }

        // 1. Vertical jump physics (gravity + clean ground landing)
        let phys_dt = dt.min(0.06);
        if self.hop_y < 0.0 || self.hop_vy.abs() > 0.5 {
            self.hop_vy += 760.0 * phys_dt;
            self.hop_y += self.hop_vy * phys_dt;
            if self.hop_y >= 0.0 {
                self.hop_y = 0.0;
                self.hop_vy = 0.0;
            }
        }

        // 2. Petting timer
        if self.behavior == MascotBehavior::Petted {
            self.pet_timer -= dt;
            if self.pet_timer <= 0.0 && self.hop_y >= -0.1 {
                self.pet_timer = 0.0;
                self.behavior = match self.mood {
                    MascotMood::Working => MascotBehavior::Typing,
                    MascotMood::WaitingApproval => MascotBehavior::AttentionHop,
                    MascotMood::Thinking => MascotBehavior::Sniffing,
                    _ => MascotBehavior::Pausing,
                };
                self.state_timer = 2.0;
            }
        } else {
            // 3. Horizontal spring-like acceleration towards target_x
            let dist = self.target_x - self.x_norm;
            if dist.abs() > 0.008 {
                let max_speed = match self.mood {
                    MascotMood::WaitingApproval => 0.34,
                    MascotMood::Working => 0.28,
                    MascotMood::Thinking => 0.16,
                    _ => 0.13,
                };
                let desired_v = (dist * 3.2).clamp(-max_speed, max_speed);
                let blend = (phys_dt * 8.5).clamp(0.0, 1.0);
                self.vx_norm += (desired_v - self.vx_norm) * blend;
                self.x_norm = (self.x_norm + self.vx_norm * phys_dt).clamp(0.04, 0.96);
                if self.vx_norm.abs() > 0.01 {
                    self.facing_left = self.vx_norm < 0.0;
                }
                self.walk_accum += self.vx_norm.abs() * phys_dt * 38.0;
                self.walk_frame = (self.walk_accum as u8) % 4;
                self.behavior = MascotBehavior::Walking;
            } else {
                // Reached target: settle cleanly
                self.x_norm = self.target_x.clamp(0.04, 0.96);
                self.vx_norm = 0.0;
                self.walk_frame = 0;

                if self.behavior == MascotBehavior::Walking {
                    self.behavior = match self.mood {
                        MascotMood::Thinking => MascotBehavior::Sniffing,
                        MascotMood::Working => MascotBehavior::Typing,
                        MascotMood::WaitingApproval => MascotBehavior::AttentionHop,
                        _ => MascotBehavior::Pausing,
                    };
                    self.state_timer = match self.mood {
                        MascotMood::Thinking => 1.5 + self.next_rand_unit() * 1.4,
                        MascotMood::WaitingApproval => 1.1,
                        _ => 2.4 + self.next_rand_unit() * 2.2,
                    };
                } else {
                    self.state_timer -= dt;
                    if self.state_timer <= 0.0 {
                        match self.mood {
                            MascotMood::Idle => {
                                // Either look the other way or start a gentle stroll
                                if self.next_rand_unit() < 0.65 {
                                    self.target_x = self.pick_roam_target(0.08, 0.92);
                                    self.behavior = MascotBehavior::Walking;
                                } else {
                                    self.facing_left = !self.facing_left;
                                    self.state_timer = 2.2 + self.next_rand_unit() * 1.8;
                                }
                            }
                            MascotMood::Thinking => {
                                // Curious sniffing stroll around the strip
                                self.target_x = self.pick_roam_target(0.10, 0.90);
                                self.behavior = MascotBehavior::Walking;
                            }
                            MascotMood::Working => {
                                // Stay at desk typing
                                self.facing_left = false;
                                self.state_timer = 0.5;
                            }
                            MascotMood::WaitingApproval => {
                                // Gentle attentive hop on the right-front
                                self.facing_left = false;
                                if self.hop_y >= -0.1 {
                                    self.hop_vy = -135.0;
                                }
                                self.state_timer = 1.6;
                            }
                            MascotMood::Error | MascotMood::Finished => {
                                self.state_timer = 3.0;
                            }
                        }
                    }
                }
            }
        }

        let next_pose = self.pose();
        (next_pose.x_norm - prev_pose.x_norm).abs() > 0.0005
            || (next_pose.hop_y - prev_pose.hop_y).abs() > 0.2
            || next_pose.facing_left != prev_pose.facing_left
            || next_pose.walk_frame != prev_pose.walk_frame
            || next_pose.behavior != prev_pose.behavior
    }
}

/// Width of the zone the mascot walks in (right end of the column, above the composer's "Gönder").
const MASCOT_ZONE_W: f32 = 260.0;

/// Compute the strip the mascot walks on: it stands directly on the composer card's top edge
/// (`content_rect` ends `MAIN_GAP` above the composer) and takes no layout space from the stream.
pub fn compute_mascot_stage_rect(content_rect: Rect, col_x: f32, col_w: f32) -> Rect {
    let zone_w = MASCOT_ZONE_W.min(col_w);
    let bottom = content_rect.y + content_rect.h + crate::theme::MAIN_GAP;
    Rect::new(
        col_x + col_w - zone_w,
        (bottom - MASCOT_STAGE_H).max(content_rect.y),
        zone_w,
        MASCOT_STAGE_H,
    )
}

/// Compute the tight logical bounding rect for the roaming mascot (used for both click hit-testing
/// and narrow damage invalidation!).
pub fn compute_mascot_hit_rect(stage_rect: Rect, pose: MascotPose) -> Rect {
    let sprite = MASCOT_STAGE_SPRITE_SIZE.min(stage_rect.h - 10.0).max(32.0);
    let pad_x = 10.0_f32;
    let travel_w = (stage_rect.w - sprite - pad_x * 2.0).max(0.0);
    let x = (stage_rect.x + pad_x + pose.x_norm.clamp(0.0, 1.0) * travel_w).round();
    let base_y = (stage_rect.y + stage_rect.h - sprite + 1.0).round();
    // Include generous vertical headroom for hops + floating status/zZz/heart badges
    Rect::new(x - 10.0, (base_y - 18.0).max(stage_rect.y - 12.0), sprite + 20.0, sprite + 24.0)
}

/// Draw the roaming mascot on its safe bottom promenade strip (zero overlap with conversation text).
#[allow(clippy::too_many_arguments)]
pub fn draw_mascot_roaming_stage(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    stage_rect: Rect,
    agent: AgentKind,
    mood: MascotMood,
    phase: u8,
    pose: MascotPose,
) {
    let c = &theme.colors;
    // The composer card's top border is the ground; only a soft contact shadow is drawn.
    let floor_y = (stage_rect.y + stage_rect.h).round();

    let sprite = MASCOT_STAGE_SPRITE_SIZE.min(stage_rect.h - 10.0).max(32.0);
    let pad_x = 10.0_f32;
    let travel_w = (stage_rect.w - sprite - pad_x * 2.0).max(0.0);
    let sx = (stage_rect.x + pad_x + pose.x_norm.clamp(0.0, 1.0) * travel_w).round();
    let base_y = (stage_rect.y + stage_rect.h - sprite + 1.0).round();
    let sy = (base_y + pose.hop_y).round();

    // Soft ground contact shadow that narrows slightly while airborne
    let air_scale = (1.0 + pose.hop_y / 42.0).clamp(0.55, 1.0);
    let shadow_w = (sprite * 0.62 * air_scale).round();
    let shadow_x = sx + (sprite - shadow_w) * 0.5;
    fill_rect(
        dl,
        Rect::new(shadow_x, floor_y - 2.0, shadow_w, 3.0),
        with_alpha(c.line_iz, 0.45 * air_scale),
        1.5,
    );

    draw_mascot_posed(dl, theme, agent, mood, phase, pose, sx, sy, sprite);

    // Subtle status whisper beside the mascot only for notable states (WaitingApproval, Error, Sleeping, Petted)
    let whisper = match (pose.behavior, mood) {
        (MascotBehavior::Sleeping, _) => Some(("uyuyor", c.text_en_soluk)),
        (MascotBehavior::Petted, _) => Some(("♥", c.accent_nane)),
        (_, MascotMood::WaitingApproval) => Some(("Onay bekliyor", c.warn_kehribar)),
        (_, MascotMood::Error) => Some(("Hata", c.err_gul)),
        (_, MascotMood::Finished) => Some(("Bitti", c.diff_ekle)),
        _ => None,
    };
    if let Some((txt, col)) = whisper {
        let on_left = pose.x_norm > 0.72;
        let tw = crate::layout::measure_width(painter, txt, FONT_SMALL - 1.5, FontFamily::Ui, Weight::Regular);
        let tx = if on_left {
            (sx - tw - 8.0).max(stage_rect.x + 4.0)
        } else {
            (sx + sprite + 6.0).min(stage_rect.x + stage_rect.w - tw - 4.0)
        };
        draw_text_centered(
            dl,
            painter,
            txt,
            tx,
            base_y + sprite - 18.0,
            16.0,
            FONT_SMALL - 1.5,
            FontFamily::Ui,
            Weight::Regular,
            col,
            TextAlign::Left,
            Some(tw + 6.0),
        );
    }
}

/// Draw one 16x16 logical pixel-grid mascot with full roaming pose (horizontal flip, walking
/// stride, sleeping `z z`, and petted heart spark).
#[allow(clippy::too_many_arguments)]
pub fn draw_mascot_posed(
    dl: &mut DisplayList,
    theme: &Theme,
    agent: AgentKind,
    mood: MascotMood,
    phase: u8,
    pose: MascotPose,
    x: f32,
    y: f32,
    size: f32,
) {
    if !x.is_finite() || !y.is_finite() || !size.is_finite() || size <= 0.0 {
        return;
    }
    let cell = (size / 16.0).max(1.0);
    let ox = x.round();
    let oy = y.round();
    let effective_phase = if pose.behavior == MascotBehavior::Walking {
        pose.walk_frame
    } else if pose.behavior == MascotBehavior::Sleeping {
        1
    } else {
        phase
    };
    let effective_mood = match pose.behavior {
        MascotBehavior::Petted => MascotMood::Finished,
        MascotBehavior::Sleeping => MascotMood::Idle,
        _ => mood,
    };
    let walk_bob = if pose.behavior == MascotBehavior::Walking && pose.walk_frame % 2 == 1 {
        -cell.round()
    } else if pose.behavior == MascotBehavior::Sleeping {
        cell.round()
    } else {
        0.0
    };

    let start_cmd = dl.commands.len();
    match agent {
        AgentKind::Claude | AgentKind::Shell => {
            draw_claude_mascot(dl, theme, effective_mood, effective_phase, ox, oy + walk_bob, cell);
        }
        AgentKind::Codex => {
            draw_codex_mascot(dl, theme, effective_mood, effective_phase, ox, oy + walk_bob, cell);
        }
        AgentKind::Agy => {
            draw_agy_mascot(dl, theme, effective_mood, effective_phase, ox, oy + walk_bob, cell);
        }
    }

    // Mirror emitted sprite pixels cleanly around sprite horizontal center when walking/facing left
    if pose.facing_left {
        let axis = ox + size * 0.5;
        for cmd in &mut dl.commands[start_cmd..] {
            if let Command::Rect { rect, .. } = cmd {
                rect.x = (2.0 * axis - (rect.x + rect.w)).round();
            }
        }
    }

    // Subtle overlay badges for Sleeping (`z z`) or Petted (tiny heart pip)
    let c = &theme.colors;
    if pose.behavior == MascotBehavior::Sleeping {
        // Tiny crisp 3x3 pixel 'z' floating softly above crown
        let col = c.text_en_soluk;
        px(dl, ox, oy, cell, 12, 0, 3, 1, col);
        px(dl, ox, oy, cell, 13, 1, 1, 1, col);
        px(dl, ox, oy, cell, 12, 2, 3, 1, col);
    } else if pose.behavior == MascotBehavior::Petted {
        // Tiny crisp 5x4 pixel heart spark above crown
        let col = c.accent_nane;
        px(dl, ox, oy, cell, 6, 0, 1, 1, col);
        px(dl, ox, oy, cell, 9, 0, 1, 1, col);
        px(dl, ox, oy, cell, 5, 1, 6, 1, col);
        px(dl, ox, oy, cell, 6, 2, 4, 1, col);
        px(dl, ox, oy, cell, 7, 3, 2, 1, col);
    }
}

/// Draw one 16x16 logical pixel-grid mascot at `(x, y)` with square `size` (recommended 48.0 px).
///
/// `phase` is a small discrete frame index (`0..4`; `0` is the calm default / reduced-motion frame).
#[allow(clippy::too_many_arguments)]
pub fn draw_mascot(
    dl: &mut DisplayList,
    theme: &Theme,
    agent: AgentKind,
    mood: MascotMood,
    phase: u8,
    x: f32,
    y: f32,
    size: f32,
) {
    if !x.is_finite() || !y.is_finite() || !size.is_finite() || size <= 0.0 {
        return;
    }
    let cell = (size / 16.0).max(1.0);
    let ox = x.round();
    let oy = y.round();
    match agent {
        AgentKind::Claude | AgentKind::Shell => {
            draw_claude_mascot(dl, theme, mood, phase, ox, oy, cell);
        }
        AgentKind::Codex => {
            draw_codex_mascot(dl, theme, mood, phase, ox, oy, cell);
        }
        AgentKind::Agy => {
            draw_agy_mascot(dl, theme, mood, phase, ox, oy, cell);
        }
    }
}

/// Compact, calm mascot companion pill rendered in the bottom-right corner of Ministür.
pub fn draw_mascot_corner_widget(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    agent: AgentKind,
    mood: MascotMood,
    phase: u8,
) {
    let c = &theme.colors;
    let border = match mood {
        MascotMood::WaitingApproval => with_alpha(c.warn_kehribar, 0.55),
        MascotMood::Error => with_alpha(c.err_gul, 0.55),
        MascotMood::Finished => with_alpha(c.diff_ekle, 0.55),
        _ => with_alpha(c.line_iz, 0.85),
    };
    let bg = match mood {
        MascotMood::WaitingApproval => with_alpha(c.warn_kehribar_zemin, 0.92),
        MascotMood::Error => with_alpha(c.err_gul_zemin, 0.92),
        _ => with_alpha(c.bg_blok, 0.92),
    };
    fill_rect_stroked(dl, rect, bg, R_CARD, border, 1.0);

    let sprite_size = 48.0_f32.min(rect.w - 12.0).min(rect.h - 22.0).max(32.0);
    let sx = rect.x + (rect.w - sprite_size) * 0.5;
    let sy = rect.y + 6.0;
    draw_mascot(dl, theme, agent, mood, phase, sx, sy, sprite_size);

    let caption_col = match mood {
        MascotMood::WaitingApproval => c.warn_kehribar,
        MascotMood::Error => c.err_gul,
        MascotMood::Finished => c.diff_ekle,
        MascotMood::Thinking | MascotMood::Working => c.accent_nane,
        MascotMood::Idle => c.text_en_soluk,
    };
    draw_text_centered(
        dl,
        painter,
        mood.label_tr(),
        rect.x + rect.w * 0.5,
        rect.y + rect.h - 19.0,
        16.0,
        FONT_SMALL - 1.5,
        FontFamily::Ui,
        if matches!(mood, MascotMood::WaitingApproval | MascotMood::Error) {
            Weight::Bold
        } else {
            Weight::Regular
        },
        caption_col,
        TextAlign::Center,
        Some(rect.w - 8.0),
    );
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn px(dl: &mut DisplayList, ox: f32, oy: f32, cell: f32, gx: i32, gy: i32, gw: i32, gh: i32, color: Rgba) {
    if gw <= 0 || gh <= 0 {
        return;
    }
    dl.push(Command::Rect {
        rect: Rect::new(
            ox + (gx as f32) * cell,
            oy + (gy as f32) * cell,
            (gw as f32) * cell,
            (gh as f32) * cell,
        ),
        color,
        radii: Radii::default(),
        stroke: None,
        shadow: None,
    });
}

fn dark_ink(theme: &Theme) -> Rgba {
    match theme.mode {
        ColorMode::Dark => theme.colors.bg_zemin,
        ColorMode::Light => theme.colors.text_baslik,
    }
}

fn draw_question_badge(dl: &mut DisplayList, ox: f32, oy: f32, cell: f32, gx: i32, gy: i32, col: Rgba) {
    // Crisp 3x5 pixel '?'
    px(dl, ox, oy, cell, gx, gy, 3, 1, col);
    px(dl, ox, oy, cell, gx + 2, gy + 1, 1, 1, col);
    px(dl, ox, oy, cell, gx + 1, gy + 2, 2, 1, col);
    px(dl, ox, oy, cell, gx + 1, gy + 4, 1, 1, col);
}

fn draw_check_badge(dl: &mut DisplayList, ox: f32, oy: f32, cell: f32, gx: i32, gy: i32, col: Rgba) {
    // Crisp 4x3 pixel checkmark
    px(dl, ox, oy, cell, gx, gy + 1, 1, 1, col);
    px(dl, ox, oy, cell, gx + 1, gy + 2, 1, 1, col);
    px(dl, ox, oy, cell, gx + 2, gy + 1, 1, 1, col);
    px(dl, ox, oy, cell, gx + 3, gy, 1, 1, col);
}

#[allow(clippy::too_many_arguments)]
fn draw_thinking_dots(dl: &mut DisplayList, ox: f32, oy: f32, cell: f32, gx: i32, gy: i32, phase: u8, active: Rgba, muted: Rgba) {
    let active_idx = (phase % 3) as i32;
    for i in 0..3 {
        let lift = if i == active_idx { -1 } else { 0 };
        let col = if i == active_idx { active } else { muted };
        px(dl, ox, oy, cell, gx + i * 2, gy + lift, 1, 1, col);
    }
}

// ---------------------------------------------------------------------------
// 1) Claude Tribute Pixel Companion
// ---------------------------------------------------------------------------

fn draw_claude_mascot(
    dl: &mut DisplayList,
    theme: &Theme,
    mood: MascotMood,
    phase: u8,
    ox: f32,
    oy: f32,
    cell: f32,
) {
    let c = &theme.colors;
    let body = c.brand_claude;
    let highlight = lerp_rgba(body, c.text_baslik, if theme.mode == ColorMode::Light { 0.08 } else { 0.22 });
    let shade = lerp_rgba(body, dark_ink(theme), 0.24);
    let eye = dark_ink(theme);
    let step = phase % 2;

    let (dx, dy) = match mood {
        MascotMood::Idle => (0, if step == 1 { 1 } else { 0 }),
        MascotMood::WaitingApproval => (0, if step == 1 { -1 } else { 0 }),
        MascotMood::Error => (if step == 1 { 1 } else { -1 }, 1),
        MascotMood::Finished => (0, if step == 1 { -1 } else { 0 }),
        _ => (0, 0),
    };

    // Crown highlight + main blocky body
    px(dl, ox, oy, cell, 4 + dx, 3 + dy, 8, 1, highlight);
    px(dl, ox, oy, cell, 3 + dx, 4 + dy, 10, 6, body);
    px(dl, ox, oy, cell, 3 + dx, 10 + dy, 10, 1, shade);

    // Side nubs / arms
    match mood {
        MascotMood::Finished => {
            px(dl, ox, oy, cell, 2 + dx, 4 + dy, 1, 3, shade);
            px(dl, ox, oy, cell, 13 + dx, 4 + dy, 1, 3, shade);
        }
        MascotMood::Working => {
            let l_y = if step == 0 { 8 } else { 9 };
            let r_y = if step == 0 { 9 } else { 8 };
            px(dl, ox, oy, cell, 2 + dx, l_y, 1, 2, shade);
            px(dl, ox, oy, cell, 13 + dx, r_y, 1, 2, shade);
        }
        _ => {
            px(dl, ox, oy, cell, 2 + dx, 6 + dy, 1, 3, shade);
            px(dl, ox, oy, cell, 13 + dx, 6 + dy, 1, 3, shade);
        }
    }

    // Four stubby pixel legs
    let leg_y = 11 + dy.min(0);
    let leg_h = if mood == MascotMood::Working { 2 } else { 3 };
    px(dl, ox, oy, cell, 4 + dx, leg_y, 1, leg_h, shade);
    px(dl, ox, oy, cell, 6 + dx, leg_y, 1, leg_h, shade);
    px(dl, ox, oy, cell, 9 + dx, leg_y, 1, leg_h, shade);
    px(dl, ox, oy, cell, 11 + dx, leg_y, 1, leg_h, shade);

    // Expressive eyes
    match mood {
        MascotMood::Idle => {
            if step == 1 {
                // Rare calm blink
                px(dl, ox, oy, cell, 5 + dx, 7 + dy, 2, 1, eye);
                px(dl, ox, oy, cell, 9 + dx, 7 + dy, 2, 1, eye);
            } else {
                px(dl, ox, oy, cell, 5 + dx, 6 + dy, 1, 2, eye);
                px(dl, ox, oy, cell, 10 + dx, 6 + dy, 1, 2, eye);
            }
        }
        MascotMood::Thinking => {
            let look = if step == 0 { -1 } else { 1 };
            px(dl, ox, oy, cell, 5 + look, 6, 1, 2, eye);
            px(dl, ox, oy, cell, 10 + look, 6, 1, 2, eye);
            draw_thinking_dots(dl, ox, oy, cell, 10, 1, phase, c.accent_nane, c.text_en_soluk);
        }
        MascotMood::Working => {
            px(dl, ox, oy, cell, 5, 6, 1, 2, eye);
            px(dl, ox, oy, cell, 10, 6, 1, 2, eye);
            // Compact mini keyboard bar at bottom
            px(dl, ox, oy, cell, 3, 13, 10, 2, c.line_bag);
            px(dl, ox, oy, cell, 4 + (step as i32) * 3, 13, 2, 1, c.accent_nane);
            px(dl, ox, oy, cell, 9 - (step as i32) * 2, 14, 2, 1, c.text_soluk);
        }
        MascotMood::WaitingApproval => {
            px(dl, ox, oy, cell, 5 + dx, 6 + dy, 1, 2, eye);
            px(dl, ox, oy, cell, 10 + dx, 6 + dy, 1, 2, eye);
            px(dl, ox, oy, cell, 7 + dx, 9 + dy, 2, 1, eye);
            draw_question_badge(dl, ox, oy, cell, 13, 0, c.warn_kehribar);
        }
        MascotMood::Error => {
            // Sad angled eyes + small frown
            px(dl, ox, oy, cell, 5 + dx, 7 + dy, 1, 1, eye);
            px(dl, ox, oy, cell, 6 + dx, 6 + dy, 1, 1, eye);
            px(dl, ox, oy, cell, 9 + dx, 6 + dy, 1, 1, eye);
            px(dl, ox, oy, cell, 10 + dx, 7 + dy, 1, 1, eye);
            px(dl, ox, oy, cell, 7 + dx, 9 + dy, 2, 1, eye);
            // Tiny error pip
            px(dl, ox, oy, cell, 14, 1, 1, 2, c.err_gul);
            px(dl, ox, oy, cell, 14, 4, 1, 1, c.err_gul);
        }
        MascotMood::Finished => {
            // Happy upturned pixels
            px(dl, ox, oy, cell, 5 + dx, 6 + dy, 2, 1, eye);
            px(dl, ox, oy, cell, 9 + dx, 6 + dy, 2, 1, eye);
            px(dl, ox, oy, cell, 7 + dx, 8 + dy, 2, 1, eye);
            draw_check_badge(dl, ox, oy, cell, 12, 0, c.diff_ekle);
        }
    }
}

// ---------------------------------------------------------------------------
// 2) Codex CRT-Headed Little Robot Mascot
// ---------------------------------------------------------------------------

fn draw_codex_mascot(
    dl: &mut DisplayList,
    theme: &Theme,
    mood: MascotMood,
    phase: u8,
    ox: f32,
    oy: f32,
    cell: f32,
) {
    let c = &theme.colors;
    let is_light = theme.mode == ColorMode::Light;
    // Retro metallic CRT shell readable on both dark and daylight themes
    let shell_light = if is_light {
        lerp_rgba(c.brand_codex, c.bg_zemin, 0.45)
    } else {
        c.brand_codex
    };
    let shell_mid = if is_light {
        lerp_rgba(c.brand_codex, c.bg_zemin, 0.28)
    } else {
        lerp_rgba(c.brand_codex, c.bg_zemin, 0.22)
    };
    let shell_dark = if is_light {
        c.brand_codex
    } else {
        lerp_rgba(c.brand_codex, c.bg_zemin, 0.44)
    };
    let screen_bg = dark_ink(theme);
    let raw_phosphor = match mood {
        MascotMood::WaitingApproval => c.warn_kehribar,
        MascotMood::Error => c.err_gul,
        MascotMood::Finished => c.diff_ekle,
        _ => c.accent_nane,
    };
    // On daylight `Beyaz`, lift semantic colors inside the dark CRT glass for crisp legibility
    let phosphor = if is_light {
        lerp_rgba(raw_phosphor, c.bg_zemin, 0.48)
    } else {
        raw_phosphor
    };
    let antenna_tip = match mood {
        MascotMood::WaitingApproval => c.warn_kehribar,
        MascotMood::Error => c.err_gul,
        MascotMood::Finished => c.diff_ekle,
        MascotMood::Thinking | MascotMood::Working => c.accent_nane,
        MascotMood::Idle => shell_light,
    };

    let step = phase % 2;
    let (dx, dy) = match mood {
        MascotMood::WaitingApproval => (0, if step == 1 { -1 } else { 0 }),
        MascotMood::Error => (if step == 1 { 1 } else { -1 }, 0),
        MascotMood::Finished => (0, if step == 1 { -1 } else { 0 }),
        _ => (0, 0),
    };

    // Antenna
    let ant_x = if mood == MascotMood::Error { 8 } else { 7 };
    px(dl, ox, oy, cell, ant_x + dx, dy.max(0), 2, 1, antenna_tip);
    px(dl, ox, oy, cell, 7 + dx, (1 + dy).max(1), 1, 2, shell_dark);

    // Bevelled CRT monitor head
    px(dl, ox, oy, cell, 3 + dx, 3 + dy, 10, 1, shell_light);
    px(dl, ox, oy, cell, 2 + dx, 4 + dy, 12, 6, shell_mid);
    px(dl, ox, oy, cell, 3 + dx, 10 + dy, 10, 1, shell_dark);

    // Recessed dark CRT screen
    px(dl, ox, oy, cell, 4 + dx, 5 + dy, 8, 4, screen_bg);

    // Neck, torso, arms & feet (move together cleanly on hop!)
    px(dl, ox, oy, cell, 6 + dx, 11 + dy, 4, 1, shell_dark);
    px(dl, ox, oy, cell, 5 + dx, 12 + dy, 6, 2, shell_mid);
    match mood {
        MascotMood::Finished => {
            px(dl, ox, oy, cell, 3 + dx, 10 + dy, 1, 2, shell_dark);
            px(dl, ox, oy, cell, 12 + dx, 10 + dy, 1, 2, shell_dark);
        }
        MascotMood::Working => {
            px(dl, ox, oy, cell, 3, 12 + (step as i32), 2, 1, shell_dark);
            px(dl, ox, oy, cell, 11, 13 - (step as i32), 2, 1, shell_dark);
        }
        _ => {
            px(dl, ox, oy, cell, 3 + dx, 12 + dy, 2, 1, shell_dark);
            px(dl, ox, oy, cell, 11 + dx, 12 + dy, 2, 1, shell_dark);
        }
    }
    px(dl, ox, oy, cell, 5 + dx, 14 + dy, 2, 2, shell_dark);
    px(dl, ox, oy, cell, 9 + dx, 14 + dy, 2, 2, shell_dark);

    // CRT face expressions
    match mood {
        MascotMood::Idle => {
            if step == 1 {
                px(dl, ox, oy, cell, 5, 6, 2, 1, phosphor);
                px(dl, ox, oy, cell, 9, 6, 2, 1, phosphor);
            } else {
                px(dl, ox, oy, cell, 5, 6, 1, 2, phosphor);
                px(dl, ox, oy, cell, 10, 6, 1, 2, phosphor);
                px(dl, ox, oy, cell, 7, 8, 2, 1, phosphor);
            }
        }
        MascotMood::Thinking => {
            let shift = if step == 0 { 0 } else { 1 };
            px(dl, ox, oy, cell, 5 + shift, 6, 1, 2, phosphor);
            px(dl, ox, oy, cell, 9 + shift, 6, 1, 2, phosphor);
            draw_thinking_dots(dl, ox, oy, cell, 10, 0, phase, c.accent_nane, c.text_en_soluk);
        }
        MascotMood::Working => {
            // Scrolling mini code-lines inside CRT screen
            let w1 = if step == 0 { 5 } else { 3 };
            let w2 = if step == 0 { 3 } else { 6 };
            px(dl, ox, oy, cell, 5, 5, w1, 1, phosphor);
            px(dl, ox, oy, cell, 5, 7, w2, 1, phosphor);
            px(dl, ox, oy, cell, 5, 8, 4, 1, c.text_soluk);
        }
        MascotMood::WaitingApproval => {
            px(dl, ox, oy, cell, 6 + dx, 5 + dy, 3, 1, phosphor);
            px(dl, ox, oy, cell, 8 + dx, 6 + dy, 1, 1, phosphor);
            px(dl, ox, oy, cell, 7 + dx, 7 + dy, 1, 1, phosphor);
            px(dl, ox, oy, cell, 7 + dx, 8 + dy, 1, 1, phosphor);
            draw_question_badge(dl, ox, oy, cell, 13, 0, c.warn_kehribar);
        }
        MascotMood::Error => {
            px(dl, ox, oy, cell, 5 + dx, 6, 1, 1, phosphor);
            px(dl, ox, oy, cell, 6 + dx, 7, 1, 1, phosphor);
            px(dl, ox, oy, cell, 9 + dx, 6, 1, 1, phosphor);
            px(dl, ox, oy, cell, 10 + dx, 7, 1, 1, phosphor);
            px(dl, ox, oy, cell, 6 + dx, 8, 4, 1, phosphor);
        }
        MascotMood::Finished => {
            px(dl, ox, oy, cell, 5 + dx, 6 + dy, 2, 1, phosphor);
            px(dl, ox, oy, cell, 9 + dx, 6 + dy, 2, 1, phosphor);
            px(dl, ox, oy, cell, 6 + dx, 8 + dy, 4, 1, phosphor);
            draw_check_badge(dl, ox, oy, cell, 12, 0, c.diff_ekle);
        }
    }
}

// ---------------------------------------------------------------------------
// 3) Gemini / agy Twin-Arch Constellation Companion (Original)
// ---------------------------------------------------------------------------

fn draw_agy_mascot(
    dl: &mut DisplayList,
    theme: &Theme,
    mood: MascotMood,
    phase: u8,
    ox: f32,
    oy: f32,
    cell: f32,
) {
    let c = &theme.colors;
    let is_light = theme.mode == ColorMode::Light;
    let body_main = if is_light {
        lerp_rgba(c.text_baslik, c.bg_panel, 0.20)
    } else {
        c.bg_yuzey_arti
    };
    let body_rim = if is_light {
        c.text_ikincil
    } else {
        c.line_bag
    };
    let visor = dark_ink(theme);

    let step = phase % 2;
    let (dx, dy) = match mood {
        MascotMood::Idle => (0, if step == 1 { 1 } else { 0 }),
        MascotMood::WaitingApproval => (0, if step == 1 { -1 } else { 0 }),
        MascotMood::Error => (if step == 1 { 1 } else { -1 }, 0),
        MascotMood::Finished => (0, if step == 1 { -1 } else { 0 }),
        _ => (0, 0),
    };

    // 4-segment architectural crest echoing agy icon palette (green / gold / coral / blue)
    px(dl, ox, oy, cell, 4 + dx, 3 + dy, 2, 1, c.brand_agy_green);
    px(dl, ox, oy, cell, 6 + dx, 3 + dy, 2, 1, c.brand_agy_gold);
    px(dl, ox, oy, cell, 8 + dx, 3 + dy, 2, 1, c.brand_agy_coral);
    px(dl, ox, oy, cell, 10 + dx, 3 + dy, 2, 1, c.brand_agy_blue);

    // Twin-arch main hull
    px(dl, ox, oy, cell, 3 + dx, 4 + dy, 10, 7, body_main);
    px(dl, ox, oy, cell, 4 + dx, 4 + dy, 8, 1, body_rim);

    // Visor window
    px(dl, ox, oy, cell, 4 + dx, 6 + dy, 8, 3, visor);

    // Twin arched legs with open arch bridge (move cleanly with dy so hop has zero gap!)
    px(dl, ox, oy, cell, 3 + dx, 11 + dy, 3, 3, body_main);
    px(dl, ox, oy, cell, 10 + dx, 11 + dy, 3, 3, body_main);
    px(dl, ox, oy, cell, 3 + dx, 14 + dy, 2, 1, c.brand_agy_green);
    px(dl, ox, oy, cell, 11 + dx, 14 + dy, 2, 1, c.brand_agy_blue);

    let visor_col = |col: Rgba| {
        if is_light {
            lerp_rgba(col, c.bg_zemin, 0.36)
        } else {
            col
        }
    };

    // Companion twin satellite pip (the "twin" motif of Gemini) + visor eyes
    match mood {
        MascotMood::Idle => {
            if step == 1 {
                px(dl, ox, oy, cell, 5, 7 + dy, 2, 1, visor_col(c.text_soluk));
                px(dl, ox, oy, cell, 9, 7 + dy, 2, 1, visor_col(c.text_soluk));
            } else {
                px(dl, ox, oy, cell, 5, 7, 2, 1, visor_col(c.brand_agy_blue));
                px(dl, ox, oy, cell, 9, 7, 2, 1, visor_col(c.brand_agy_green));
            }
            px(dl, ox, oy, cell, 14, 5 + (step as i32), 2, 2, c.brand_agy_gold);
        }
        MascotMood::Thinking => {
            let look = if step == 0 { -1 } else { 1 };
            px(dl, ox, oy, cell, 5 + look, 7, 2, 1, visor_col(c.brand_agy_blue));
            px(dl, ox, oy, cell, 9 + look, 7, 2, 1, visor_col(c.brand_agy_green));
            // Companion twin node orbits between left and right above crown
            let sat_x = if step == 0 { 1 } else { 13 };
            px(dl, ox, oy, cell, sat_x, 2, 2, 2, c.brand_agy_gold);
            draw_thinking_dots(dl, ox, oy, cell, 6, 1, phase, c.brand_agy_blue, c.text_en_soluk);
        }
        MascotMood::Working => {
            let left_col = visor_col(if step == 0 { c.brand_agy_green } else { c.brand_agy_gold });
            let right_col = visor_col(if step == 0 { c.brand_agy_blue } else { c.brand_agy_coral });
            px(dl, ox, oy, cell, 5, 7, 2, 1, left_col);
            px(dl, ox, oy, cell, 9, 7, 2, 1, right_col);
            // Twin satellite hovers near a tiny work pip
            px(dl, ox, oy, cell, 14, 9 - (step as i32), 2, 2, c.brand_agy_blue);
            px(dl, ox, oy, cell, 6, 13, 4, 1, c.brand_agy_gold);
        }
        MascotMood::WaitingApproval => {
            let eye_c = visor_col(c.warn_kehribar);
            px(dl, ox, oy, cell, 5 + dx, 7 + dy, 2, 1, eye_c);
            px(dl, ox, oy, cell, 9 + dx, 7 + dy, 2, 1, eye_c);
            px(dl, ox, oy, cell, 1, 5 + dy, 2, 2, c.brand_agy_gold);
            draw_question_badge(dl, ox, oy, cell, 13, 0, c.warn_kehribar);
        }
        MascotMood::Error => {
            let eye_c = visor_col(c.err_gul);
            px(dl, ox, oy, cell, 5 + dx, 6, 1, 1, eye_c);
            px(dl, ox, oy, cell, 6 + dx, 7, 1, 1, eye_c);
            px(dl, ox, oy, cell, 9 + dx, 6, 1, 1, eye_c);
            px(dl, ox, oy, cell, 10 + dx, 7, 1, 1, eye_c);
            px(dl, ox, oy, cell, 14, 11, 2, 2, c.err_gul);
        }
        MascotMood::Finished => {
            px(dl, ox, oy, cell, 5 + dx, 6 + dy, 2, 1, visor_col(c.brand_agy_green));
            px(dl, ox, oy, cell, 9 + dx, 6 + dy, 2, 1, visor_col(c.brand_agy_blue));
            px(dl, ox, oy, cell, 7 + dx, 8 + dy, 2, 1, visor_col(c.brand_agy_gold));
            px(dl, ox, oy, cell, 1, 2 + dy, 2, 2, c.brand_agy_gold);
            draw_check_badge(dl, ox, oy, cell, 12, 0, c.brand_agy_green);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ColorTheme;

    #[test]
    fn all_mascots_render_across_all_moods_and_all_six_themes() {
        for variant in ColorTheme::ALL {
            let theme = Theme::for_color_theme(variant);
            for agent in [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy] {
                for mood in MascotMood::ALL {
                    for phase in 0..2 {
                        let mut dl = DisplayList::default();
                        draw_mascot(&mut dl, &theme, agent, mood, phase, 10.0, 10.0, 48.0);
                        assert!(
                            dl.commands.len() >= 10,
                            "expected rich pixel sprite for {agent:?}/{mood:?}/{variant:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn roaming_mascot_walks_reacts_to_moods_pets_sleeps_and_respects_reduced_motion() {
        let mut walker = MascotWalker::new();
        let start_x = walker.pose().x_norm;

        // 1. Stroll moves across strip within bounds and cycles walk stride frames
        walker.start_stroll();
        let mut saw_walk_stride = false;
        let mut moved = false;
        for _ in 0..80 {
            walker.step(0.033, false);
            let p = walker.pose();
            assert!((0.03..=0.97).contains(&p.x_norm));
            if p.walk_frame > 0 {
                saw_walk_stride = true;
            }
            if (p.x_norm - start_x).abs() > 0.08 {
                moved = true;
            }
        }
        assert!(moved, "roaming mascot must move across the promenade strip");
        assert!(saw_walk_stride, "walking must cycle stride frames");

        // 2. WaitingApproval moves toward right-front and hops
        walker.set_mood(MascotMood::WaitingApproval);
        let mut saw_hop = false;
        for _ in 0..90 {
            walker.step(0.033, false);
            if walker.pose().hop_y < -2.0 {
                saw_hop = true;
            }
        }
        assert!(saw_hop, "WaitingApproval must trigger an attentive hop");
        assert!(
            walker.pose().x_norm > 0.75,
            "WaitingApproval should bring mascot to right-front, got {}",
            walker.pose().x_norm
        );

        // 3. Prolonged Idle transitions to Sleeping with zero wakeups
        walker.set_mood(MascotMood::Idle);
        for _ in 0..30 {
            if walker.behavior() == MascotBehavior::Sleeping {
                break;
            }
            walker.step(1.5, false);
        }
        assert_eq!(walker.behavior(), MascotBehavior::Sleeping);
        assert!(
            walker.next_step_delay(false).is_none(),
            "sleeping mascot must request zero frames"
        );

        // 4. Click-to-pet wakes sleeping mascot and jumps
        walker.trigger_pet();
        assert_eq!(walker.behavior(), MascotBehavior::Petted);
        walker.step(0.033, false);
        assert!(walker.pose().hop_y < -1.0, "petting must launch a jump");

        // 5. Reduced motion snaps static and requests zero frames
        walker.step(0.033, true);
        assert!(walker.next_step_delay(true).is_none());
        assert_eq!(walker.pose().hop_y, 0.0);
        assert_eq!(walker.pose().walk_frame, 0);
    }
}
