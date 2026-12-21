//! Quota strip, narrow-window progressive disclosure rules, agy group popover, and variants board.

mod board;
mod density;
mod strip;

/// Nominal quota bar track width (used by popover/legacy measurements).
pub const QUOTA_BAR_WIDTH: f32 = 56.0;
/// Inter-capsule gap between sibling floating provider capsules (`10 px`, matching floating tabs).
pub const QUOTA_PROVIDER_GAP: f32 = 10.0;
/// Popover bar width (`Kota.dc.html:66`).
pub const QUOTA_POPOVER_BAR_WIDTH: f32 = 120.0;
/// Strip width corresponding to a 1280 px main window (`1280 - 296 sidebar - 40 pad = 944 px`).
/// Below this threshold the narrow-window progressive hiding rule engages automatically.
pub const QUOTA_NARROW_STRIP_THRESHOLD: f32 = 944.0;

pub use board::{
    compute_agy_popover_rect, draw_agy_group_popover, draw_agy_group_popover_with_mode,
    draw_quota_board,
};
pub use density::{QuotaDensity, measure_quota_strip_width, select_quota_density};
pub(crate) use density::{compute_quota_chip_rects, compute_quota_provider_rects};
pub use strip::{
    draw_quota_strip, draw_quota_strip_live, draw_quota_strip_live_animated,
    draw_quota_strip_live_with_mode,
};
