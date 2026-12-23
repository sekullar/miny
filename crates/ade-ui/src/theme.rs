use ade_core::{Radii, Rgba, Weight};

/// Transparent color token so components never construct raw `Rgba(0, 0, 0, 0)`.
pub const TRANSPARENT: Rgba = Rgba(0, 0, 0, 0);

/// High-level luminance polarity (`Dark` vs `Light`), derived from [`ColorTheme`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorMode {
    #[default]
    Dark,
    Light,
}

/// Six user-selectable Miny color themes:
/// - `Nane` (Default): checkpoint4 dark slate + muted mint accent.
/// - `Mavi`: dark slate + cool desaturated steel-blue accent.
/// - `Pembe`: dark slate + muted dusty mauve-rose accent.
/// - `Kirmizi`: dark slate + deep warm garnet-red accent (error stays distinct coral-orange).
/// - `Siyah`: true OLED black (`#000000`) + calm monochrome silver-white accent.
/// - `Beyaz`: composed daylight light theme with crisp studio surfaces and deep teal accent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorTheme {
    #[default]
    Nane,
    Mavi,
    Pembe,
    Kirmizi,
    Siyah,
    Beyaz,
}

impl ColorTheme {
    pub const ALL: [ColorTheme; 6] = [
        ColorTheme::Nane,
        ColorTheme::Mavi,
        ColorTheme::Pembe,
        ColorTheme::Kirmizi,
        ColorTheme::Siyah,
        ColorTheme::Beyaz,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            ColorTheme::Nane => "Nane",
            ColorTheme::Mavi => "Mavi",
            ColorTheme::Pembe => "Pembe",
            ColorTheme::Kirmizi => "Kırmızı",
            ColorTheme::Siyah => "Siyah",
            ColorTheme::Beyaz => "Beyaz",
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            ColorTheme::Nane => "nane",
            ColorTheme::Mavi => "mavi",
            ColorTheme::Pembe => "pembe",
            ColorTheme::Kirmizi => "kirmizi",
            ColorTheme::Siyah => "siyah",
            ColorTheme::Beyaz => "beyaz",
        }
    }

    pub const fn color_mode(self) -> ColorMode {
        match self {
            ColorTheme::Beyaz => ColorMode::Light,
            _ => ColorMode::Dark,
        }
    }

    /// Representative swatch color displayed in the Settings color theme picker.
    pub const fn swatch_color(self) -> Rgba {
        match self {
            ColorTheme::Nane => Rgba::rgb(0x79, 0xBD, 0xB1),
            ColorTheme::Mavi => Rgba::rgb(0x73, 0xA8, 0xD4),
            ColorTheme::Pembe => Rgba::rgb(0xCE, 0x8F, 0xA9),
            ColorTheme::Kirmizi => Rgba::rgb(0xD2, 0x76, 0x74),
            ColorTheme::Siyah => Rgba::rgb(0x10, 0x10, 0x12),
            ColorTheme::Beyaz => Rgba::rgb(0xF5, 0xF7, 0xFA),
        }
    }
}

/// Complete ANSI 16-color + default foreground/background/cursor/selection palette for the terminal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TerminalPalette {
    pub ansi: [Rgba; 16],
    pub fg: Rgba,
    pub bg: Rgba,
    pub cursor: Rgba,
    pub selection_bg: Rgba,
}

impl TerminalPalette {
    pub const fn slate_dark(cursor: Rgba, selection_bg: Rgba) -> Self {
        Self {
            ansi: [
                Rgba::rgb(27, 35, 40),    // 0 black
                Rgba::rgb(229, 140, 140), // 1 red
                Rgba::rgb(143, 201, 160), // 2 green
                Rgba::rgb(221, 181, 107), // 3 yellow
                Rgba::rgb(143, 168, 224), // 4 blue
                Rgba::rgb(176, 154, 216), // 5 magenta
                Rgba::rgb(124, 205, 190), // 6 cyan
                Rgba::rgb(196, 204, 207), // 7 white
                Rgba::rgb(112, 124, 130), // 8 bright black (readable comment gray)
                Rgba::rgb(240, 160, 160), // 9 bright red
                Rgba::rgb(166, 220, 180), // 10 bright green
                Rgba::rgb(233, 201, 132), // 11 bright yellow
                Rgba::rgb(165, 187, 234), // 12 bright blue
                Rgba::rgb(196, 176, 228), // 13 bright magenta
                Rgba::rgb(154, 224, 210), // 14 bright cyan
                Rgba::rgb(220, 226, 228), // 15 bright white
            ],
            fg: Rgba::rgb(0xBE, 0xC7, 0xCA),
            bg: Rgba::rgb(0x12, 0x17, 0x1A),
            cursor,
            selection_bg,
        }
    }

    pub const fn oled_black() -> Self {
        Self {
            ansi: [
                Rgba::rgb(24, 24, 28),    // 0 black
                Rgba::rgb(228, 142, 142), // 1 red
                Rgba::rgb(144, 206, 164), // 2 green
                Rgba::rgb(224, 188, 114), // 3 yellow
                Rgba::rgb(148, 176, 230), // 4 blue
                Rgba::rgb(184, 162, 224), // 5 magenta
                Rgba::rgb(138, 210, 200), // 6 cyan
                Rgba::rgb(214, 214, 220), // 7 white
                Rgba::rgb(122, 122, 132), // 8 bright black
                Rgba::rgb(242, 166, 166), // 9 bright red
                Rgba::rgb(170, 224, 186), // 10 bright green
                Rgba::rgb(238, 208, 142), // 11 bright yellow
                Rgba::rgb(172, 194, 238), // 12 bright blue
                Rgba::rgb(206, 186, 236), // 13 bright magenta
                Rgba::rgb(166, 228, 220), // 14 bright cyan
                Rgba::rgb(242, 242, 245), // 15 bright white
            ],
            fg: Rgba::rgb(0xD6, 0xD6, 0xDC),
            bg: Rgba::rgb(0x00, 0x00, 0x00),
            cursor: Rgba::rgb(0xDC, 0xDC, 0xE2),
            selection_bg: Rgba::rgb(0x28, 0x28, 0x30),
        }
    }

    pub const fn daylight_light() -> Self {
        Self {
            ansi: [
                Rgba::rgb(21, 29, 36),    // 0 black (deep ink)
                Rgba::rgb(176, 56, 64),   // 1 red (deep crimson)
                Rgba::rgb(25, 105, 84),   // 2 green (deep forest teal)
                Rgba::rgb(138, 88, 16),   // 3 yellow (warm ochre)
                Rgba::rgb(37, 94, 158),   // 4 blue (deep cobalt)
                Rgba::rgb(124, 68, 142),  // 5 magenta (muted plum)
                Rgba::rgb(26, 108, 96),   // 6 cyan (studio teal)
                Rgba::rgb(77, 91, 102),   // 7 white (dark slate on light bg)
                Rgba::rgb(96, 110, 122),  // 8 bright black (comment slate)
                Rgba::rgb(196, 62, 70),   // 9 bright red
                Rgba::rgb(30, 122, 96),   // 10 bright green
                Rgba::rgb(156, 98, 18),   // 11 bright yellow
                Rgba::rgb(46, 108, 178),  // 12 bright blue
                Rgba::rgb(142, 80, 162),  // 13 bright magenta
                Rgba::rgb(30, 124, 110),  // 14 bright cyan
                Rgba::rgb(38, 49, 58),    // 15 bright white (primary ink)
            ],
            fg: Rgba::rgb(0x26, 0x31, 0x3A),
            bg: Rgba::rgb(0xFB, 0xFB, 0xFC),
            cursor: Rgba::rgb(0x1A, 0x6C, 0x60),
            selection_bg: Rgba::rgb(0xCF, 0xE5, 0xE1),
        }
    }

    /// Resolve a standard 256-color xterm index (0..=255) cleanly against this palette.
    pub fn indexed(&self, idx: u8) -> Rgba {
        if idx < 16 {
            self.ansi[idx as usize]
        } else if idx < 232 {
            let n = idx - 16;
            let f = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Rgba::rgb(f(n / 36), f((n % 36) / 6), f(n % 6))
        } else {
            let v = 8 + (idx - 232) * 10;
            Rgba::rgb(v, v, v)
        }
    }

    pub fn lerp(&self, other: &Self, t: f32) -> Self {
        let mut ansi = [TRANSPARENT; 16];
        for i in 0..16 {
            ansi[i] = lerp_color(self.ansi[i], other.ansi[i], t);
        }
        Self {
            ansi,
            fg: lerp_color(self.fg, other.fg, t),
            bg: lerp_color(self.bg, other.bg, t),
            cursor: lerp_color(self.cursor, other.cursor, t),
            selection_bg: lerp_color(self.selection_bg, other.selection_bg, t),
        }
    }
}

/// Complete single-source-of-truth UI & Terminal palette (`crates/ade-ui/src/theme.rs`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    // Background layers (base -> elevated)
    pub bg_zemin: Rgba,
    pub bg_panel: Rgba,
    pub bg_blok: Rgba,
    pub bg_kuyu: Rgba,
    pub bg_yuzey: Rgba,
    pub bg_odak_satir: Rgba,
    pub bg_yuzey_arti: Rgba,
    /// Subtle pill/kbd/chip fill visible on top of `bg_yuzey` in both dark and light themes.
    pub bg_chip_aktif: Rgba,
    pub line_iz: Rgba,
    pub line_bag: Rgba,
    pub state_bilinmiyor: Rgba,

    // Interactive hover/press/focus tokens
    pub hover_yuzey: Rgba,
    pub press_yuzey: Rgba,
    pub hover_border: Rgba,
    pub focus_ring: Rgba,

    // Text hierarchy
    pub text_baslik: Rgba,
    pub text_govde: Rgba,
    pub text_ikincil: Rgba,
    pub text_soluk: Rgba,
    pub text_en_soluk: Rgba,

    // Primary theme accent (named `accent_nane*` for token stability across all 6 themes)
    pub accent_nane: Rgba,
    pub accent_nane_acik: Rgba,
    pub accent_nane_zemin: Rgba,
    pub accent_nane_zemin_arti: Rgba,

    // Semantic warning (amber & pale yellow)
    pub warn_kehribar: Rgba,
    pub warn_kehribar_acik: Rgba,
    pub warn_kehribar_soluk: Rgba,
    pub warn_kehribar_zemin: Rgba,
    pub warn_kehribar_dugme: Rgba,

    pub warn_sari: Rgba,
    pub warn_sari_zemin: Rgba,

    // Semantic error
    pub err_gul: Rgba,
    pub err_gul_zemin: Rgba,
    pub err_gul_iz: Rgba,
    /// High-contrast foreground rendered over solid danger/close fills.
    pub on_danger: Rgba,

    // Diff and badge foreground
    pub diff_ekle: Rgba,
    pub diff_ekle_zemin: Rgba,
    pub badge_ustu: Rgba,

    // Brand colors (Claude orange & agy 4-band tokens stay disciplined; Codex adapts dark/light ink)
    pub brand_claude: Rgba,
    pub brand_codex: Rgba,
    pub brand_agy_green: Rgba,
    pub brand_agy_gold: Rgba,
    pub brand_agy_coral: Rgba,
    pub brand_agy_blue: Rgba,

    // Presentation shadows & modal scrims
    pub shadow_soft: Rgba,
    pub shadow_popover: Rgba,
    pub scrim_modal: Rgba,
    pub scrim_confirm: Rgba,

    // Terminal ANSI 16 + fg/bg/cursor/selection
    pub terminal: TerminalPalette,
}

impl Palette {
    /// Default Miny theme (`Nane`): exact checkpoint4 slate-dark + muted mint palette.
    pub const fn nane() -> Self {
        Self {
            bg_zemin: Rgba::rgb(0x12, 0x17, 0x1A),
            bg_panel: Rgba::rgb(0x15, 0x1B, 0x1E),
            bg_blok: Rgba::rgb(0x17, 0x1D, 0x20),
            bg_kuyu: Rgba::rgb(0x18, 0x20, 0x24),
            bg_yuzey: Rgba::rgb(0x1C, 0x24, 0x28),
            bg_odak_satir: Rgba::rgb(0x1D, 0x25, 0x29),
            bg_yuzey_arti: Rgba::rgb(0x22, 0x2B, 0x30),
            bg_chip_aktif: Rgba::rgb(0x22, 0x2B, 0x30),
            line_iz: Rgba::rgb(0x26, 0x30, 0x36),
            line_bag: Rgba::rgb(0x2B, 0x35, 0x3B),
            state_bilinmiyor: Rgba::rgb(0x5E, 0x6D, 0x75),

            hover_yuzey: Rgba::rgb(0x26, 0x31, 0x37),
            press_yuzey: Rgba::rgb(0x14, 0x1B, 0x1F),
            hover_border: Rgba::rgb(0x36, 0x45, 0x4D),
            focus_ring: Rgba::rgb(0x79, 0xBD, 0xB1),

            text_baslik: Rgba::rgb(0xCF, 0xD6, 0xD8),
            text_govde: Rgba::rgb(0xBE, 0xC7, 0xCA),
            text_ikincil: Rgba::rgb(0xB3, 0xBC, 0xC0),
            text_soluk: Rgba::rgb(0x8F, 0x9A, 0x9F),
            text_en_soluk: Rgba::rgb(0x7C, 0x87, 0x8C),

            accent_nane: Rgba::rgb(0x79, 0xBD, 0xB1),
            accent_nane_acik: Rgba::rgb(0x92, 0xC7, 0xBD),
            accent_nane_zemin: Rgba::rgb(0x1A, 0x2A, 0x29),
            accent_nane_zemin_arti: Rgba::rgb(0x22, 0x37, 0x35),

            warn_kehribar: Rgba::rgb(0xCF, 0xAE, 0x72),
            warn_kehribar_acik: Rgba::rgb(0xE0, 0xC7, 0x92),
            warn_kehribar_soluk: Rgba::rgb(0xA8, 0xA2, 0x8F),
            warn_kehribar_zemin: Rgba::rgb(0x1F, 0x1D, 0x17),
            warn_kehribar_dugme: Rgba::rgb(0x3A, 0x33, 0x23),

            warn_sari: Rgba::rgb(0xBF, 0xAE, 0x84),
            warn_sari_zemin: Rgba::rgb(0x25, 0x22, 0x19),

            err_gul: Rgba::rgb(0xD4, 0x93, 0x93),
            err_gul_zemin: Rgba::rgb(0x23, 0x1C, 0x1E),
            err_gul_iz: Rgba::rgb(0x2E, 0x22, 0x24),
            on_danger: Rgba::rgb(0x1A, 0x11, 0x12),

            diff_ekle: Rgba::rgb(0x94, 0xC6, 0xBC),
            diff_ekle_zemin: Rgba::rgb(0x17, 0x23, 0x24),
            badge_ustu: Rgba::rgb(0x1E, 0x1B, 0x13),

            brand_claude: Rgba::rgb(0xD9, 0x77, 0x57),
            brand_codex: Rgba::rgb(0xC9, 0xD0, 0xD3),
            brand_agy_green: Rgba::rgb(0x46, 0xB8, 0x7A),
            brand_agy_gold: Rgba::rgb(0xE2, 0xB4, 0x4A),
            brand_agy_coral: Rgba::rgb(0xE0, 0x62, 0x5E),
            brand_agy_blue: Rgba::rgb(0x55, 0x98, 0xE6),

            shadow_soft: Rgba(0, 0, 0, 115),
            shadow_popover: Rgba(0, 0, 0, 128),
            scrim_modal: Rgba(0x0C, 0x10, 0x12, 148),
            scrim_confirm: Rgba(0x0C, 0x10, 0x12, 160),

            terminal: TerminalPalette::slate_dark(
                Rgba::rgb(0x79, 0xBD, 0xB1),
                Rgba::rgb(0x1F, 0x33, 0x32),
            ),
        }
    }

    /// `Mavi`: incumbent dark slate surfaces + cool, desaturated steel-blue accent (zero neon).
    pub const fn mavi() -> Self {
        let mut p = Self::nane();
        p.accent_nane = Rgba::rgb(0x73, 0xA8, 0xD4);
        p.accent_nane_acik = Rgba::rgb(0x9A, 0xC4, 0xE6);
        p.accent_nane_zemin = Rgba::rgb(0x18, 0x24, 0x2F);
        p.accent_nane_zemin_arti = Rgba::rgb(0x21, 0x31, 0x40);
        p.focus_ring = Rgba::rgb(0x73, 0xA8, 0xD4);
        p.diff_ekle = Rgba::rgb(0x88, 0xBF, 0xA8);
        p.diff_ekle_zemin = Rgba::rgb(0x16, 0x23, 0x21);
        p.terminal = TerminalPalette::slate_dark(
            Rgba::rgb(0x73, 0xA8, 0xD4),
            Rgba::rgb(0x1E, 0x2F, 0x3F),
        );
        p
    }

    /// `Pembe`: incumbent dark slate surfaces + muted dusty rose-mauve accent (no bubblegum/neon).
    pub const fn pembe() -> Self {
        let mut p = Self::nane();
        p.accent_nane = Rgba::rgb(0xCE, 0x8F, 0xA9);
        p.accent_nane_acik = Rgba::rgb(0xE2, 0xB2, 0xC6);
        p.accent_nane_zemin = Rgba::rgb(0x29, 0x1C, 0x23);
        p.accent_nane_zemin_arti = Rgba::rgb(0x36, 0x24, 0x2E);
        p.focus_ring = Rgba::rgb(0xCE, 0x8F, 0xA9);
        // Keep error coral-vermilion clearly separated from mauve-pink accent.
        p.err_gul = Rgba::rgb(0xE0, 0x86, 0x75);
        p.err_gul_zemin = Rgba::rgb(0x28, 0x1A, 0x18);
        p.err_gul_iz = Rgba::rgb(0x38, 0x23, 0x20);
        p.diff_ekle = Rgba::rgb(0x88, 0xBF, 0xA8);
        p.diff_ekle_zemin = Rgba::rgb(0x16, 0x23, 0x21);
        p.terminal = TerminalPalette::slate_dark(
            Rgba::rgb(0xCE, 0x8F, 0xA9),
            Rgba::rgb(0x34, 0x23, 0x2C),
        );
        p
    }

    /// `Kirmizi`: incumbent dark slate surfaces + deep warm garnet-red accent.
    /// Error uses a distinct warm vermilion-amber hue so errors never blend into the red accent.
    pub const fn kirmizi() -> Self {
        let mut p = Self::nane();
        p.accent_nane = Rgba::rgb(0xD4, 0x79, 0x78);
        p.accent_nane_acik = Rgba::rgb(0xE8, 0xA6, 0xA5);
        p.accent_nane_zemin = Rgba::rgb(0x2C, 0x1B, 0x1C);
        p.accent_nane_zemin_arti = Rgba::rgb(0x3A, 0x23, 0x25);
        p.focus_ring = Rgba::rgb(0xD4, 0x79, 0x78);
        // Distinct orange-coral danger color separated in hue & luminance from crimson accent.
        p.err_gul = Rgba::rgb(0xEC, 0x98, 0x62);
        p.err_gul_zemin = Rgba::rgb(0x2B, 0x1E, 0x16);
        p.err_gul_iz = Rgba::rgb(0x3B, 0x27, 0x1B);
        p.warn_kehribar = Rgba::rgb(0xD8, 0xC1, 0x74);
        p.warn_kehribar_acik = Rgba::rgb(0xE6, 0xD3, 0x96);
        p.diff_ekle = Rgba::rgb(0x88, 0xBF, 0xA8);
        p.diff_ekle_zemin = Rgba::rgb(0x16, 0x23, 0x21);
        p.terminal = TerminalPalette::slate_dark(
            Rgba::rgb(0xD4, 0x79, 0x78),
            Rgba::rgb(0x38, 0x22, 0x24),
        );
        p
    }

    /// `Siyah`: true OLED black (`#000000`) + ultra-calm monochrome silver-white accent.
    pub const fn siyah() -> Self {
        Self {
            bg_zemin: Rgba::rgb(0x00, 0x00, 0x00),
            bg_panel: Rgba::rgb(0x08, 0x08, 0x09),
            bg_blok: Rgba::rgb(0x0F, 0x0F, 0x11),
            bg_kuyu: Rgba::rgb(0x14, 0x14, 0x17),
            bg_yuzey: Rgba::rgb(0x19, 0x19, 0x1D),
            bg_odak_satir: Rgba::rgb(0x1D, 0x1D, 0x22),
            bg_yuzey_arti: Rgba::rgb(0x25, 0x25, 0x2B),
            bg_chip_aktif: Rgba::rgb(0x25, 0x25, 0x2B),
            line_iz: Rgba::rgb(0x2B, 0x2B, 0x32),
            line_bag: Rgba::rgb(0x36, 0x36, 0x3F),
            state_bilinmiyor: Rgba::rgb(0x66, 0x66, 0x70),

            hover_yuzey: Rgba::rgb(0x2A, 0x2A, 0x31),
            press_yuzey: Rgba::rgb(0x0B, 0x0B, 0x0D),
            hover_border: Rgba::rgb(0x40, 0x40, 0x4A),
            focus_ring: Rgba::rgb(0xDC, 0xDC, 0xE2),

            text_baslik: Rgba::rgb(0xF2, 0xF2, 0xF4),
            text_govde: Rgba::rgb(0xD6, 0xD6, 0xDC),
            text_ikincil: Rgba::rgb(0xBC, 0xBC, 0xC4),
            text_soluk: Rgba::rgb(0x9A, 0x9A, 0xA4),
            text_en_soluk: Rgba::rgb(0x84, 0x84, 0x8E),

            accent_nane: Rgba::rgb(0xDC, 0xDC, 0xE2),
            accent_nane_acik: Rgba::rgb(0xF5, 0xF5, 0xF7),
            accent_nane_zemin: Rgba::rgb(0x22, 0x22, 0x28),
            accent_nane_zemin_arti: Rgba::rgb(0x2F, 0x2F, 0x37),

            warn_kehribar: Rgba::rgb(0xD4, 0xB4, 0x75),
            warn_kehribar_acik: Rgba::rgb(0xE6, 0xCE, 0x9B),
            warn_kehribar_soluk: Rgba::rgb(0xAD, 0xA5, 0x90),
            warn_kehribar_zemin: Rgba::rgb(0x1B, 0x18, 0x12),
            warn_kehribar_dugme: Rgba::rgb(0x35, 0x2E, 0x20),

            warn_sari: Rgba::rgb(0xC7, 0xB6, 0x86),
            warn_sari_zemin: Rgba::rgb(0x20, 0x1D, 0x14),

            err_gul: Rgba::rgb(0xDE, 0x8E, 0x8E),
            err_gul_zemin: Rgba::rgb(0x20, 0x15, 0x17),
            err_gul_iz: Rgba::rgb(0x30, 0x1E, 0x21),
            on_danger: Rgba::rgb(0x14, 0x0C, 0x0D),

            diff_ekle: Rgba::rgb(0x8C, 0xC6, 0xAA),
            diff_ekle_zemin: Rgba::rgb(0x12, 0x1F, 0x1B),
            badge_ustu: Rgba::rgb(0x11, 0x11, 0x14),

            brand_claude: Rgba::rgb(0xD9, 0x77, 0x57),
            brand_codex: Rgba::rgb(0xE4, 0xE4, 0xE8),
            brand_agy_green: Rgba::rgb(0x46, 0xB8, 0x7A),
            brand_agy_gold: Rgba::rgb(0xE2, 0xB4, 0x4A),
            brand_agy_coral: Rgba::rgb(0xE0, 0x62, 0x5E),
            brand_agy_blue: Rgba::rgb(0x55, 0x98, 0xE6),

            shadow_soft: Rgba(0, 0, 0, 175),
            shadow_popover: Rgba(0, 0, 0, 210),
            scrim_modal: Rgba(0, 0, 0, 176),
            scrim_confirm: Rgba(0, 0, 0, 196),

            terminal: TerminalPalette::oled_black(),
        }
    }

    /// `Beyaz`: composed daylight light theme (soft studio paper, deep slate inks, gentle shadows).
    pub const fn beyaz() -> Self {
        Self {
            bg_zemin: Rgba::rgb(0xFB, 0xFB, 0xFC),
            bg_panel: Rgba::rgb(0xEE, 0xF1, 0xF5),
            bg_blok: Rgba::rgb(0xE6, 0xEB, 0xF0),
            bg_kuyu: Rgba::rgb(0xE1, 0xE7, 0xED),
            bg_yuzey: Rgba::rgb(0xFF, 0xFF, 0xFF),
            bg_odak_satir: Rgba::rgb(0xDC, 0xE4, 0xEC),
            bg_yuzey_arti: Rgba::rgb(0xFF, 0xFF, 0xFF),
            bg_chip_aktif: Rgba::rgb(0xE6, 0xEB, 0xF0),
            line_iz: Rgba::rgb(0xCB, 0xD4, 0xDD),
            line_bag: Rgba::rgb(0xB8, 0xC3, 0xCE),
            state_bilinmiyor: Rgba::rgb(0x64, 0x71, 0x7D),

            hover_yuzey: Rgba::rgb(0xD8, 0xE1, 0xEA),
            press_yuzey: Rgba::rgb(0xCC, 0xD7, 0xE2),
            hover_border: Rgba::rgb(0xAE, 0xBC, 0xC9),
            focus_ring: Rgba::rgb(0x1A, 0x6C, 0x60),

            text_baslik: Rgba::rgb(0x15, 0x1D, 0x24),
            text_govde: Rgba::rgb(0x26, 0x31, 0x3A),
            text_ikincil: Rgba::rgb(0x39, 0x46, 0x51),
            text_soluk: Rgba::rgb(0x4D, 0x5B, 0x66),
            text_en_soluk: Rgba::rgb(0x52, 0x60, 0x6C),

            accent_nane: Rgba::rgb(0x1A, 0x6C, 0x60),
            accent_nane_acik: Rgba::rgb(0x12, 0x54, 0x4A),
            accent_nane_zemin: Rgba::rgb(0xD7, 0xEB, 0xE7),
            accent_nane_zemin_arti: Rgba::rgb(0xC2, 0xE0, 0xDA),

            warn_kehribar: Rgba::rgb(0x88, 0x56, 0x0E),
            warn_kehribar_acik: Rgba::rgb(0x69, 0x40, 0x06),
            warn_kehribar_soluk: Rgba::rgb(0x64, 0x4E, 0x29),
            warn_kehribar_zemin: Rgba::rgb(0xF6, 0xEE, 0xDD),
            warn_kehribar_dugme: Rgba::rgb(0xE9, 0xD6, 0xB0),

            warn_sari: Rgba::rgb(0x76, 0x55, 0x10),
            warn_sari_zemin: Rgba::rgb(0xF4, 0xEE, 0xDB),

            err_gul: Rgba::rgb(0xAE, 0x36, 0x3E),
            err_gul_zemin: Rgba::rgb(0xF8, 0xE5, 0xE6),
            err_gul_iz: Rgba::rgb(0xE6, 0xC2, 0xC5),
            on_danger: Rgba::rgb(0xFF, 0xFF, 0xFF),

            diff_ekle: Rgba::rgb(0x17, 0x67, 0x52),
            diff_ekle_zemin: Rgba::rgb(0xDD, 0xEF, 0xE9),
            badge_ustu: Rgba::rgb(0xFF, 0xFF, 0xFF),

            brand_claude: Rgba::rgb(0xD9, 0x77, 0x57),
            brand_codex: Rgba::rgb(0x1A, 0x22, 0x28),
            brand_agy_green: Rgba::rgb(0x16, 0x87, 0x4E),
            brand_agy_gold: Rgba::rgb(0xB8, 0x80, 0x10),
            brand_agy_coral: Rgba::rgb(0xC6, 0x3A, 0x36),
            brand_agy_blue: Rgba::rgb(0x22, 0x66, 0xC4),

            shadow_soft: Rgba(16, 24, 32, 24),
            shadow_popover: Rgba(16, 24, 32, 42),
            scrim_modal: Rgba(16, 24, 32, 84),
            scrim_confirm: Rgba(16, 24, 32, 108),

            terminal: TerminalPalette::daylight_light(),
        }
    }

    pub const fn dark() -> Self {
        Self::nane()
    }

    pub const fn for_mode(mode: ColorMode) -> Self {
        match mode {
            ColorMode::Dark => Self::nane(),
            ColorMode::Light => Self::beyaz(),
        }
    }

    pub const fn for_theme(theme: ColorTheme) -> Self {
        match theme {
            ColorTheme::Nane => Self::nane(),
            ColorTheme::Mavi => Self::mavi(),
            ColorTheme::Pembe => Self::pembe(),
            ColorTheme::Kirmizi => Self::kirmizi(),
            ColorTheme::Siyah => Self::siyah(),
            ColorTheme::Beyaz => Self::beyaz(),
        }
    }

    /// Linearly interpolate two palettes for soft theme transitions (`t` in `0.0..=1.0`).
    pub fn lerp(&self, other: &Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        if t <= 0.0005 {
            return *self;
        }
        if t >= 0.9995 {
            return *other;
        }
        Self {
            bg_zemin: lerp_color(self.bg_zemin, other.bg_zemin, t),
            bg_panel: lerp_color(self.bg_panel, other.bg_panel, t),
            bg_blok: lerp_color(self.bg_blok, other.bg_blok, t),
            bg_kuyu: lerp_color(self.bg_kuyu, other.bg_kuyu, t),
            bg_yuzey: lerp_color(self.bg_yuzey, other.bg_yuzey, t),
            bg_odak_satir: lerp_color(self.bg_odak_satir, other.bg_odak_satir, t),
            bg_yuzey_arti: lerp_color(self.bg_yuzey_arti, other.bg_yuzey_arti, t),
            bg_chip_aktif: lerp_color(self.bg_chip_aktif, other.bg_chip_aktif, t),
            line_iz: lerp_color(self.line_iz, other.line_iz, t),
            line_bag: lerp_color(self.line_bag, other.line_bag, t),
            state_bilinmiyor: lerp_color(self.state_bilinmiyor, other.state_bilinmiyor, t),
            hover_yuzey: lerp_color(self.hover_yuzey, other.hover_yuzey, t),
            press_yuzey: lerp_color(self.press_yuzey, other.press_yuzey, t),
            hover_border: lerp_color(self.hover_border, other.hover_border, t),
            focus_ring: lerp_color(self.focus_ring, other.focus_ring, t),
            text_baslik: lerp_color(self.text_baslik, other.text_baslik, t),
            text_govde: lerp_color(self.text_govde, other.text_govde, t),
            text_ikincil: lerp_color(self.text_ikincil, other.text_ikincil, t),
            text_soluk: lerp_color(self.text_soluk, other.text_soluk, t),
            text_en_soluk: lerp_color(self.text_en_soluk, other.text_en_soluk, t),
            accent_nane: lerp_color(self.accent_nane, other.accent_nane, t),
            accent_nane_acik: lerp_color(self.accent_nane_acik, other.accent_nane_acik, t),
            accent_nane_zemin: lerp_color(self.accent_nane_zemin, other.accent_nane_zemin, t),
            accent_nane_zemin_arti: lerp_color(
                self.accent_nane_zemin_arti,
                other.accent_nane_zemin_arti,
                t,
            ),
            warn_kehribar: lerp_color(self.warn_kehribar, other.warn_kehribar, t),
            warn_kehribar_acik: lerp_color(self.warn_kehribar_acik, other.warn_kehribar_acik, t),
            warn_kehribar_soluk: lerp_color(
                self.warn_kehribar_soluk,
                other.warn_kehribar_soluk,
                t,
            ),
            warn_kehribar_zemin: lerp_color(
                self.warn_kehribar_zemin,
                other.warn_kehribar_zemin,
                t,
            ),
            warn_kehribar_dugme: lerp_color(
                self.warn_kehribar_dugme,
                other.warn_kehribar_dugme,
                t,
            ),
            warn_sari: lerp_color(self.warn_sari, other.warn_sari, t),
            warn_sari_zemin: lerp_color(self.warn_sari_zemin, other.warn_sari_zemin, t),
            err_gul: lerp_color(self.err_gul, other.err_gul, t),
            err_gul_zemin: lerp_color(self.err_gul_zemin, other.err_gul_zemin, t),
            err_gul_iz: lerp_color(self.err_gul_iz, other.err_gul_iz, t),
            on_danger: lerp_color(self.on_danger, other.on_danger, t),
            diff_ekle: lerp_color(self.diff_ekle, other.diff_ekle, t),
            diff_ekle_zemin: lerp_color(self.diff_ekle_zemin, other.diff_ekle_zemin, t),
            badge_ustu: lerp_color(self.badge_ustu, other.badge_ustu, t),
            brand_claude: lerp_color(self.brand_claude, other.brand_claude, t),
            brand_codex: lerp_color(self.brand_codex, other.brand_codex, t),
            brand_agy_green: lerp_color(self.brand_agy_green, other.brand_agy_green, t),
            brand_agy_gold: lerp_color(self.brand_agy_gold, other.brand_agy_gold, t),
            brand_agy_coral: lerp_color(self.brand_agy_coral, other.brand_agy_coral, t),
            brand_agy_blue: lerp_color(self.brand_agy_blue, other.brand_agy_blue, t),
            shadow_soft: lerp_color(self.shadow_soft, other.shadow_soft, t),
            shadow_popover: lerp_color(self.shadow_popover, other.shadow_popover, t),
            scrim_modal: lerp_color(self.scrim_modal, other.scrim_modal, t),
            scrim_confirm: lerp_color(self.scrim_confirm, other.scrim_confirm, t),
            terminal: self.terminal.lerp(&other.terminal, t),
        }
    }

    /// Context remaining ring color threshold (`>= 50` theme accent, `20..50` amber, `< 20` error).
    pub const fn ring_color(&self, remaining_pct: u8) -> Rgba {
        if remaining_pct >= 50 {
            self.accent_nane
        } else if remaining_pct >= 20 {
            self.warn_kehribar
        } else {
            self.err_gul
        }
    }

    /// Quota remaining bar fill color (`0` error, `< 15` pale yellow, otherwise theme accent).
    pub const fn quota_fill_color(&self, remaining_pct: u8) -> Rgba {
        if remaining_pct == 0 {
            self.err_gul
        } else if remaining_pct < 15 {
            self.warn_sari
        } else {
            self.accent_nane
        }
    }

    /// Quota percentage text color (`0` error, `< 15` pale yellow, otherwise secondary text).
    pub const fn quota_pct_color(&self, remaining_pct: u8) -> Rgba {
        if remaining_pct == 0 {
            self.err_gul
        } else if remaining_pct < 15 {
            self.warn_sari
        } else {
            self.text_ikincil
        }
    }

    /// Quota bar fill color evaluated by USED percentage (`>= 100` error, `> 80` warning, else accent).
    pub const fn quota_fill_color_for_used(&self, used_pct: u8) -> Rgba {
        if used_pct >= 100 {
            self.err_gul
        } else if used_pct > 80 {
            self.warn_sari
        } else {
            self.accent_nane
        }
    }

    /// Quota percentage text color evaluated by USED percentage (`>= 100` error, `> 80` warning, else secondary).
    pub const fn quota_pct_color_for_used(&self, used_pct: u8) -> Rgba {
        if used_pct >= 100 {
            self.err_gul
        } else if used_pct > 80 {
            self.warn_sari
        } else {
            self.text_ikincil
        }
    }
}

/// Shared theme struct combining active [`ColorTheme`], [`ColorMode`], and [`Palette`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub color_theme: ColorTheme,
    pub mode: ColorMode,
    pub colors: Palette,
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

impl Theme {
    pub const fn dark() -> Self {
        Self::for_color_theme(ColorTheme::Nane)
    }

    pub const fn for_color_theme(color_theme: ColorTheme) -> Self {
        Self {
            color_theme,
            mode: color_theme.color_mode(),
            colors: Palette::for_theme(color_theme),
        }
    }

    /// Build a blended theme during short theme crossfade transitions.
    pub fn blended(from: ColorTheme, to: ColorTheme, t: f32) -> Self {
        let p_from = Palette::for_theme(from);
        let p_to = Palette::for_theme(to);
        Self {
            color_theme: to,
            mode: if t >= 0.5 {
                to.color_mode()
            } else {
                from.color_mode()
            },
            colors: p_from.lerp(&p_to, t),
        }
    }
}

// ---------------------------------------------------------------------------
// WCAG 2.1 Relative Luminance & Contrast Ratio Utilities
// ---------------------------------------------------------------------------

/// Compute WCAG 2.1 relative luminance (`0.0..=1.0`) of an sRGB color.
pub fn relative_luminance(c: Rgba) -> f32 {
    fn lin(channel: u8) -> f32 {
        let s = f32::from(channel) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2)
}

/// Compute WCAG 2.1 contrast ratio (`1.0..=21.0`) between two opaque sRGB colors.
pub fn contrast_ratio(fg: Rgba, bg: Rgba) -> f32 {
    let l1 = relative_luminance(fg);
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

#[inline]
fn lerp_color(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let inv = 1.0 - t;
    Rgba(
        (f32::from(a.0) * inv + f32::from(b.0) * t).round() as u8,
        (f32::from(a.1) * inv + f32::from(b.1) * t).round() as u8,
        (f32::from(a.2) * inv + f32::from(b.2) * t).round() as u8,
        (f32::from(a.3) * inv + f32::from(b.3) * t).round() as u8,
    )
}

// Font weight policy (`ade-core` provides Figtree 400 and 600 only; no 500 or 700 face).
// Every checkpoint4 `500` weight is explicitly rounded to 400 (`Weight::Regular`) or 600 (`Weight::Bold`),
// and `700` headings round to 600 (`Weight::Bold`). `Weight::Medium` is intentionally unused.
pub const FONT_WEIGHT_400: Weight = Weight::Regular;
pub const FONT_WEIGHT_600: Weight = Weight::Bold;

// Typography scale (logical px)
pub const FONT_LOGO: f32 = 18.0;
pub const FONT_SESSION_TITLE: f32 = 16.0;
pub const FONT_MINISTUR_BODY: f32 = 15.0;
pub const FONT_BODY: f32 = 14.0;
/// QR codes are always black on white so any camera reads them on every theme.
pub const QR_LIGHT: Rgba = Rgba::rgb(255, 255, 255);
pub const QR_DARK: Rgba = Rgba::rgb(0, 0, 0);

pub const FONT_SMALL: f32 = 13.0;
pub const FONT_TERMINAL: f32 = 13.5;
pub const FONT_MONO_SMALL: f32 = 13.0;

// Terminal metrics: JetBrains Mono 13.5px with line-height ratio 1.556 (21.0px)
pub const TERMINAL_LINE_RATIO: f32 = 1.556;
pub const TERMINAL_LINE_HEIGHT: f32 = 21.0; // 13.5 * 1.556 = 21.006 -> 21.0px
pub const TERMINAL_CELL_WIDTH: f32 = 8.1; // 13.5 * 0.6 advance

// Window and panel dimensions (checkpoint4 1600x960)
pub const WINDOW_W: f32 = 1600.0;
pub const WINDOW_H: f32 = 960.0;
pub const QUOTA_BOARD_W: f32 = 1400.0;
pub const QUOTA_BOARD_H: f32 = 1160.0;

pub const SIDEBAR_W: f32 = 296.0;
pub const SIDEBAR_PAD_TOP: f32 = 16.0;
pub const SIDEBAR_PAD_X: f32 = 12.0;
pub const SIDEBAR_PAD_BOTTOM: f32 = 14.0;
pub const SIDEBAR_GAP: f32 = 16.0;

pub const MAIN_PAD_TOP: f32 = 14.0;
pub const MAIN_PAD_X: f32 = 20.0;
pub const MAIN_PAD_BOTTOM: f32 = 16.0;
pub const MAIN_GAP: f32 = 12.0;

pub const TAB_BAR_H: f32 = 40.0;
pub const TAB_H: f32 = 36.0;
pub const SESSION_HEADER_H: f32 = 32.0;
pub const QUOTA_STRIP_H: f32 = 48.0;
pub const ROW_H: f32 = 46.0;
pub const CHILD_ROW_H: f32 = 40.0;

// Corner radii
pub const R_QUOTA_BAR: f32 = 2.0;
pub const R_BADGE: f32 = 6.0;
pub const R_TOGGLE_BTN: f32 = 7.0;
pub const R_SMALL_BTN: f32 = 8.0;
pub const R_MED_BTN: f32 = 9.0;
pub const R_ROW: f32 = 10.0;
pub const R_CARD: f32 = 12.0;
pub const R_BUBBLE: f32 = 14.0;

pub const fn uniform_radii(r: f32) -> Radii {
    Radii {
        tl: r,
        tr: r,
        br: r,
        bl: r,
    }
}

pub const fn circle_radii(diameter: f32) -> Radii {
    uniform_radii(diameter * 0.5)
}

/// Apply an opacity multiplier to an `Rgba` color without needing extra opacity commands.
pub fn with_alpha(c: Rgba, factor: f32) -> Rgba {
    let a = ((c.3 as f32) * factor.clamp(0.0, 1.0)).round() as u8;
    Rgba(c.0, c.1, c.2, a)
}
