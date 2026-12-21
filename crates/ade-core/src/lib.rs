//! Drawing-independent display lists and a small CPU renderer.
use fontdue::{Font, FontSettings};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform,
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    fn intersect(self, b: Self) -> Option<Self> {
        let x = self.x.max(b.x);
        let y = self.y.max(b.y);
        let r = (self.x + self.w).min(b.x + b.w);
        let d = (self.y + self.h).min(b.y + b.h);
        (r > x && d > y).then(|| Self::new(x, y, r - x, d - y))
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);
impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self(r, g, b, 255)
    }
    fn color(self) -> Color {
        Color::from_rgba8(self.0, self.1, self.2, self.3)
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Radii {
    pub tl: f32,
    pub tr: f32,
    pub br: f32,
    pub bl: f32,
}
#[derive(Clone, Copy, Debug)]
pub struct StrokeStyle {
    pub color: Rgba,
    pub width: f32,
}
#[derive(Clone, Debug)]
pub struct Gradient {
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub stops: Vec<(f32, Rgba)>,
}
#[derive(Clone, Debug)]
pub struct Cell {
    pub ch: char,
    pub fg: Rgba,
    pub bg: Option<Rgba>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct Cursor {
    pub row: usize,
    pub col: usize,
    pub color: Rgba,
}
#[derive(Clone, Debug)]
pub enum Command {
    Rect {
        rect: Rect,
        color: Rgba,
        radii: Radii,
        stroke: Option<StrokeStyle>,
        shadow: Option<(f32, f32, f32, Rgba)>,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: Rgba,
        width: f32,
    },
    Ring {
        cx: f32,
        cy: f32,
        r: f32,
        width: f32,
        start: f32,
        sweep: f32,
        color: Rgba,
        round_cap: bool,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
        color: Rgba,
        size: f32,
        font: FontFamily,
        weight: Weight,
        align: TextAlign,
        max_width: Option<f32>,
        ellipsis: bool,
    },
    Icon {
        name: String,
        x: f32,
        y: f32,
        size: f32,
        override_color: Option<Rgba>,
    },
    PushClip(Rect),
    PopClip,
    TermGrid {
        x: f32,
        y: f32,
        cell_w: f32,
        cell_h: f32,
        rows: Vec<Vec<Cell>>,
        cursor: Option<Cursor>,
    },
    Opacity(f32),
    GradientRect {
        rect: Rect,
        radii: Radii,
        gradient: Gradient,
    },
}
#[derive(Clone, Copy, Debug, Default)]
pub enum FontFamily {
    #[default]
    Ui,
    Mono,
    Symbol,
    Emoji,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Weight {
    #[default]
    Regular,
    Medium,
    Bold,
}
#[derive(Clone, Copy, Debug, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}
#[derive(Clone, Debug, Default)]
pub struct DisplayList {
    pub commands: Vec<Command>,
    pub background: Rgba,
}
impl DisplayList {
    pub fn push(&mut self, c: Command) {
        self.commands.push(c)
    }
}
#[derive(Clone, Debug, Default)]
pub struct Damage {
    pub rects: Vec<Rect>,
}
impl Damage {
    pub fn full(w: f32, h: f32) -> Self {
        Self {
            rects: vec![Rect::new(0., 0., w, h)],
        }
    }
    pub fn add(&mut self, r: Rect) {
        self.rects.push(r)
    }
}

#[derive(Default)]
struct Fonts {
    ui: Vec<Font>,
    mono: Vec<Font>,
    symbol: Vec<Font>,
    emoji: Vec<Font>,
    missing: HashSet<char>,
    fallback_fonts: Vec<Arc<Font>>,
    fallback_attempted: HashSet<String>,
    loaded_bytes: usize,
}
impl Fonts {
    fn load(root: &Path) -> Self {
        let mut f = Self::default();
        let mut loaded_bytes = 0;
        let add = |out: &mut Vec<Font>, p: PathBuf| {
            if let Ok(bytes) = fs::read(p)
                && let Ok(font) = Font::from_bytes(bytes, FontSettings::default())
            {
                out.push(font)
            }
        };
        let regular = root.join("assets/fonts/Figtree-Regular.ttf");
        let semibold = root.join("assets/fonts/Figtree-SemiBold.ttf");
        if regular.is_file() && semibold.is_file() {
            add(&mut f.ui, regular);
            add(&mut f.ui, semibold);
        } else {
            add(&mut f.ui, root.join("assets/fonts/Figtree-Variable.ttf"));
        }
        add(
            &mut f.mono,
            root.join("assets/fonts/JetBrainsMono-Regular.ttf"),
        );
        add(
            &mut f.mono,
            root.join("assets/fonts/JetBrainsMono-Bold.ttf"),
        );
        loaded_bytes += fs::metadata(root.join("assets/fonts/Figtree-Regular.ttf"))
            .map_or(0, |m| m.len() as usize)
            + fs::metadata(root.join("assets/fonts/Figtree-SemiBold.ttf"))
                .map_or(0, |m| m.len() as usize)
            + fs::metadata(root.join("assets/fonts/Figtree-Variable.ttf"))
                .map_or(0, |m| m.len() as usize)
            + fs::metadata(root.join("assets/fonts/JetBrainsMono-Regular.ttf"))
                .map_or(0, |m| m.len() as usize)
            + fs::metadata(root.join("assets/fonts/JetBrainsMono-Bold.ttf"))
                .map_or(0, |m| m.len() as usize);
        f.loaded_bytes = loaded_bytes;
        f
    }
    fn ensure_glyph(&mut self, ch: char, family: FontFamily, weight: Weight) {
        let covered = self
            .chain(family, weight)
            .iter()
            .any(|font| font.lookup_glyph_index(ch) != 0);
        if covered || self.missing.contains(&ch) {
            return;
        }
        let code = ch as u32;
        let candidates: &[&str] = if (0x1f000..=0x1faff).contains(&code) {
            &["seguiemj.ttf"]
        } else if (0x2300..=0x27ff).contains(&code) || (0x2000..=0x22ff).contains(&code) {
            &["seguisym.ttf", "segoeui.ttf"]
        } else if (0x2e80..=0x9fff).contains(&code) || (0xac00..=0xd7af).contains(&code) {
            &[]
        } else {
            &[
                "CascadiaMono.ttf",
                "CascadiaCode.ttf",
                "seguisym.ttf",
                "segoeui.ttf",
                "seguiemj.ttf",
            ]
        };
        for name in candidates {
            if self.fallback_attempted.contains(*name) {
                continue;
            }
            self.fallback_attempted.insert((*name).to_owned());
            let path = PathBuf::from(r"C:\Windows\Fonts").join(name);
            if let Some(font) = cached_system_font(&path) {
                self.loaded_bytes = self.loaded_bytes.max(system_font_bytes());
                self.fallback_fonts.push(font);
                if self
                    .fallback_fonts
                    .last()
                    .is_some_and(|f| f.lookup_glyph_index(ch) != 0)
                {
                    return;
                }
            }
        }
        self.missing.insert(ch);
    }
    fn chain(&self, family: FontFamily, weight: Weight) -> Vec<&Font> {
        let mut v = Vec::new();
        match family {
            FontFamily::Ui => {
                let i = usize::from(weight == Weight::Bold || weight == Weight::Medium);
                if let Some(x) = self.ui.get(i).or_else(|| self.ui.first()) {
                    v.push(x)
                }
            }
            FontFamily::Mono => {
                if weight == Weight::Bold && self.mono.len() > 1 {
                    v.push(&self.mono[1])
                } else if let Some(x) = self.mono.first() {
                    v.push(x)
                }
            }
            FontFamily::Symbol => {}
            FontFamily::Emoji => {}
        };
        v.extend(self.mono.iter());
        v.extend(self.symbol.iter());
        v.extend(self.emoji.iter());
        v.extend(self.fallback_fonts.iter().map(Arc::as_ref));
        v
    }
}

fn system_font_cache() -> &'static Mutex<HashMap<PathBuf, Arc<Font>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<Font>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}
fn cached_system_font(path: &Path) -> Option<Arc<Font>> {
    let mut cache = system_font_cache().lock().ok()?;
    if let Some(font) = cache.get(path) {
        return Some(Arc::clone(font));
    }
    let bytes = fs::read(path).ok()?;
    let font = Arc::new(Font::from_bytes(bytes, FontSettings::default()).ok()?);
    cache.insert(path.to_path_buf(), Arc::clone(&font));
    Some(font)
}
fn system_font_bytes() -> usize {
    system_font_cache()
        .lock()
        .map(|cache| {
            cache
                .keys()
                .filter_map(|p| fs::metadata(p).ok())
                .map(|m| m.len() as usize)
                .sum()
        })
        .unwrap_or(0)
}

pub struct CpuPainter {
    pixmap: Pixmap,
    dpi: f32,
    fonts: Fonts,
    icons: HashMap<String, PathBuf>,
    opacity: f32,
    clip_masks: HashMap<[u32; 4], Arc<tiny_skia::Mask>>,
    glyph_cache: HashMap<GlyphCacheKey, GlyphBitmap>,
    glyph_cache_order: VecDeque<GlyphCacheKey>,
}
const GLYPH_CACHE_LIMIT: usize = 2048;
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct GlyphCacheKey {
    ch: char,
    family: u8,
    weight: u8,
    size: u32,
}
struct GlyphBitmap {
    metrics: fontdue::Metrics,
    bitmap: Vec<u8>,
}
/// Text extent in logical pixels for the requested logical font size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMetrics {
    pub width: f32,
    pub height: f32,
    pub baseline: f32,
}
impl CpuPainter {
    /// Create a retained CPU surface using physical dimensions and a logical-pixel DPI scale.
    ///
    /// ```
    /// use ade_core::{Command, CpuPainter, Damage, DisplayList, Radii, Rect, Rgba};
    /// let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    /// let mut painter = CpuPainter::new(64, 64, 1.0, root);
    /// let mut list = DisplayList::default();
    /// list.push(Command::Rect {
    ///     rect: Rect::new(4.0, 4.0, 24.0, 24.0), color: Rgba::rgb(20, 30, 40),
    ///     radii: Radii::default(), stroke: None, shadow: None,
    /// });
    /// painter.render(&list, &Damage::full(64.0, 64.0));
    /// assert_eq!(painter.pixels().width(), 64);
    /// ```
    pub fn new(width: u32, height: u32, dpi: f32, project_root: impl AsRef<Path>) -> Self {
        let root = project_root.as_ref();
        let icons = fs::read_dir(root.join("assets/icons"))
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                Some((p.file_stem()?.to_string_lossy().into_owned(), p))
            })
            .collect();
        Self {
            pixmap: Pixmap::new(width.max(1), height.max(1))
                .or_else(|| Pixmap::new(1, 1))
                .unwrap_or_else(|| unreachable!("tiny-skia must support a 1x1 pixmap")),
            dpi: if dpi.is_finite() && dpi > 0. {
                dpi.min(16.)
            } else {
                1.
            },
            fonts: Fonts::load(root),
            icons,
            opacity: 1.,
            clip_masks: HashMap::new(),
            glyph_cache: HashMap::new(),
            glyph_cache_order: VecDeque::new(),
        }
    }
    pub fn pixels(&self) -> &Pixmap {
        &self.pixmap
    }
    /// Resize the retained surface while keeping loaded fonts and icons.
    pub fn resize(&mut self, width: u32, height: u32, dpi: f32) {
        let width = width.max(1);
        let height = height.max(1);
        if let Some(pixmap) = Pixmap::new(width, height) {
            self.pixmap = pixmap;
        }
        self.dpi = if dpi.is_finite() && dpi > 0. {
            dpi.min(16.)
        } else {
            1.
        };
        self.clip_masks.clear();
    }
    /// Load fallback faces needed by the common terminal and status symbols.
    /// Call during application startup to move first-use font loading off a later frame.
    pub fn warm_up(&mut self) {
        for ch in [
            '\u{23bf}', '\u{2442}', '\u{273b}', '\u{25cf}', '\u{23fa}', '\u{2713}',
        ] {
            self.fonts
                .ensure_glyph(ch, FontFamily::Mono, Weight::Regular);
        }
    }
    /// Measure a single line of text, including fallback fonts. `size` is in logical pixels.
    /// Returned width, height and baseline are in logical pixels.
    pub fn measure_text(
        &mut self,
        text: &str,
        size: f32,
        family: FontFamily,
        weight: Weight,
    ) -> TextMetrics {
        if !size.is_finite() || size <= 0. || text.len() > 65_536 {
            return TextMetrics::default();
        }
        for ch in text.chars() {
            self.fonts.ensure_glyph(ch, family, weight);
        }
        let fonts = self.fonts.chain(family, weight);
        if fonts.is_empty() {
            return TextMetrics::default();
        }
        let (ascent, descent) = fonts
            .iter()
            .filter_map(|f| f.horizontal_line_metrics(size))
            .map(|m| (m.ascent, m.descent))
            .next()
            .unwrap_or((size * 0.8, -size * 0.2));
        TextMetrics {
            width: if text.is_empty() {
                0.
            } else {
                measure(&fonts, text, size)
            },
            height: (ascent - descent).max(0.),
            baseline: ascent,
        }
    }
    /// Legacy byte estimate; this is not a process-memory measurement and excludes parsed font data.
    /// Use `examples/mem` for Windows `PrivateMemorySize64` measurements.
    pub fn estimated_memory_bytes(&self) -> usize {
        self.pixmap.data().len() + self.fonts.loaded_bytes
    }
    pub fn save_png(&self, path: impl AsRef<Path>) -> std::io::Result<()> {
        if let Some(p) = path.as_ref().parent() {
            fs::create_dir_all(p)?
        }
        self.pixmap.save_png(path).map_err(std::io::Error::other)
    }
    pub fn render(&mut self, list: &DisplayList, damage: &Damage) {
        if !self.dpi.is_finite() {
            return;
        }
        let scale = self.dpi;
        let areas = if damage.rects.is_empty() {
            return;
        } else {
            damage.rects.clone()
        };
        for area in areas {
            self.clip_masks.clear();
            if !valid_rect(area) {
                continue;
            }
            let d = scale_rect(area, scale);
            let Some(clipped) = d.intersect(Rect::new(
                0.,
                0.,
                self.pixmap.width() as f32,
                self.pixmap.height() as f32,
            )) else {
                continue;
            };
            let left = clipped.x.floor();
            let top = clipped.y.floor();
            let right = (clipped.x + clipped.w).ceil();
            let bottom = (clipped.y + clipped.h).ceil();
            let clipped = Rect::new(left, top, right - left, bottom - top);
            let mut bg = Paint::default();
            bg.set_color(list.background.color());
            self.pixmap
                .fill_rect(ts_rect(clipped), &bg, Transform::identity(), None);
            let mut clips = vec![Rect::new(
                0.,
                0.,
                self.pixmap.width() as f32,
                self.pixmap.height() as f32,
            )];
            self.opacity = 1.;
            for cmd in &list.commands {
                match cmd {
                    Command::PushClip(r) if valid_rect(*r) => {
                        let s = scale_rect(*r, scale);
                        clips.push(
                            clips
                                .last()
                                .copied()
                                .unwrap()
                                .intersect(s)
                                .unwrap_or_default(),
                        )
                    }
                    Command::PopClip => {
                        if clips.len() > 1 {
                            clips.pop();
                        }
                    }
                    Command::Opacity(a) => self.opacity = a.clamp(0., 1.),
                    Command::PushClip(_) => clips.push(Rect::default()),
                    _ => {
                        let effective = clips.last().copied().unwrap().intersect(clipped);
                        if let Some(clip) = effective.filter(|_| command_is_finite(cmd))
                            && let Some(bounds) = command_bounds(cmd).map(|b| scale_rect(b, scale))
                            && bounds.intersect(clip).is_some()
                        {
                            // Avoid clip-mask rounding whenever the command fits inside the clip.
                            let draw_clip = if contains(clip, bounds) {
                                Rect::new(
                                    0.,
                                    0.,
                                    self.pixmap.width() as f32,
                                    self.pixmap.height() as f32,
                                )
                            } else {
                                clip
                            };
                            self.draw(cmd, scale, draw_clip)
                        } else if command_bounds(cmd).is_none() && command_is_finite(cmd) {
                            // State commands such as opacity are handled above; no drawing needed.
                        }
                    }
                }
            }
        }
    }
    fn draw(&mut self, c: &Command, s: f32, clip: Rect) {
        match c {
            Command::Rect {
                rect,
                color,
                radii,
                stroke,
                shadow,
            } => {
                let r = scale_rect(*rect, s);
                if let Some((dx, dy, blur, col)) = shadow {
                    let extent = blur * s / 3.;
                    for layer in (1..=3).rev() {
                        let t = layer as f32 / 3.;
                        let spread = extent * t;
                        let alpha = (col.3 as f32 * (1. - t * 0.65)).round() as u8;
                        let sh = Rect::new(
                            r.x + dx * s - spread,
                            r.y + dy * s - spread,
                            r.w + spread * 2.,
                            r.h + spread * 2.,
                        );
                        self.fill_round(
                            sh,
                            radii_scaled(*radii, s),
                            Rgba(col.0, col.1, col.2, alpha),
                            clip,
                        )
                    }
                }
                let rad = radii_scaled(*radii, s);
                let inset = rad.tl.max(rad.tr).max(rad.br).max(rad.bl);
                if clip.x >= r.x + inset
                    && clip.y >= r.y + inset
                    && clip.x + clip.w <= r.x + r.w - inset
                    && clip.y + clip.h <= r.y + r.h - inset
                {
                    let mut paint = Paint::default();
                    paint.set_color(mult_alpha(*color, self.opacity).color());
                    self.pixmap
                        .fill_rect(ts_rect(clip), &paint, Transform::identity(), None);
                } else {
                    self.fill_round(r, rad, *color, clip);
                }
                if let Some(st) = stroke {
                    self.stroke_round(r, radii_scaled(*radii, s), st.color, st.width * s, clip)
                }
            }
            Command::GradientRect {
                rect,
                radii,
                gradient,
            } => {
                let r = scale_rect(*rect, s);
                if let Some(shape) = round_path(r, radii_scaled(*radii, s)) {
                    self.fill_gradient(r, gradient, &shape, Transform::identity(), clip)
                }
            }
            Command::Line {
                x1,
                y1,
                x2,
                y2,
                color,
                width,
            } => {
                let mut p = Paint::default();
                p.set_color(mult_alpha(*color, self.opacity).color());
                let mut b = PathBuilder::new();
                b.move_to(x1 * s, y1 * s);
                b.line_to(x2 * s, y2 * s);
                if let Some(path) = b.finish() {
                    let m = self.cached_clip_mask(clip);
                    self.pixmap.stroke_path(
                        &path,
                        &p,
                        &Stroke {
                            width: width * s,
                            line_cap: LineCap::Round,
                            line_join: LineJoin::Round,
                            ..Stroke::default()
                        },
                        Transform::identity(),
                        m.as_deref(),
                    );
                }
            }
            Command::Ring {
                cx,
                cy,
                r,
                width,
                start,
                sweep,
                color,
                round_cap,
            } => {
                let mut p = Paint::default();
                p.set_color(mult_alpha(*color, self.opacity).color());
                let path = arc_path(cx * s, cy * s, r * s, *start, *sweep);
                if let Some(path) = path {
                    let mask = self.cached_clip_mask(clip);
                    self.pixmap.stroke_path(
                        &path,
                        &p,
                        &Stroke {
                            width: width * s,
                            line_cap: if *round_cap {
                                LineCap::Round
                            } else {
                                LineCap::Butt
                            },
                            ..Stroke::default()
                        },
                        Transform::identity(),
                        mask.as_deref(),
                    );
                }
            }
            Command::Text {
                x,
                y,
                text,
                color,
                size,
                font,
                weight,
                align,
                max_width,
                ellipsis,
            } => self.draw_text(
                *x * s,
                *y * s,
                text,
                *color,
                *size * s,
                *font,
                *weight,
                *align,
                max_width.map(|x| x * s),
                *ellipsis,
                false,
                clip,
            ),
            Command::Icon {
                name,
                x,
                y,
                size,
                override_color,
            } => self.draw_icon(name, *x * s, *y * s, *size * s, *override_color, clip),
            Command::TermGrid {
                x,
                y,
                cell_w,
                cell_h,
                rows,
                cursor,
            } => self.draw_grid(
                *x * s,
                *y * s,
                *cell_w * s,
                *cell_h * s,
                rows,
                *cursor,
                clip,
            ),
            _ => {}
        }
    }
    fn fill_round(&mut self, r: Rect, rad: Radii, color: Rgba, clip: Rect) {
        let Some(path) = round_path(r, rad) else {
            return;
        };
        let mut p = Paint::default();
        p.set_color(mult_alpha(color, self.opacity).color());
        let mask = self.cached_clip_mask(clip);
        self.pixmap.fill_path(
            &path,
            &p,
            FillRule::Winding,
            Transform::identity(),
            mask.as_deref(),
        );
    }
    fn stroke_round(&mut self, r: Rect, rad: Radii, color: Rgba, width: f32, clip: Rect) {
        if let Some(path) = round_path(r, rad) {
            let mut p = Paint::default();
            p.set_color(mult_alpha(color, self.opacity).color());
            let mask = self.cached_clip_mask(clip);
            self.pixmap.stroke_path(
                &path,
                &p,
                &Stroke {
                    width,
                    ..Stroke::default()
                },
                Transform::identity(),
                mask.as_deref(),
            );
        }
    }
    fn fill_gradient(
        &mut self,
        r: Rect,
        g: &Gradient,
        shape: &tiny_skia::Path,
        transform: Transform,
        clip: Rect,
    ) {
        let mut m = if is_full_clip(clip, self.pixmap.width(), self.pixmap.height()) {
            let mut mask = tiny_skia::Mask::new(self.pixmap.width(), self.pixmap.height()).unwrap();
            mask.data_mut().fill(255);
            mask
        } else {
            mask_for(self.pixmap.width(), self.pixmap.height(), clip)
        };
        m.intersect_path(shape, FillRule::Winding, true, transform);
        let (x1, y1) = g.from;
        let (x2, y2) = g.to;
        let (dx, dy) = (x2 - x1, y2 - y1);
        let denominator = (dx * dx + dy * dy).max(0.001);
        if !valid_rect(r)
            || r.w > self.pixmap.width() as f32 * 2.
            || r.h > self.pixmap.height() as f32 * 2.
        {
            return;
        }
        let width = r.w.ceil().clamp(1., self.pixmap.width().max(1) as f32) as u32;
        let height = r.h.ceil().clamp(1., self.pixmap.height().max(1) as f32) as u32;
        let mut gradient = Pixmap::new(width, height).unwrap();
        for py in 0..height {
            for px in 0..width {
                let nx = (px as f32 + 0.5) / width as f32;
                let ny = (py as f32 + 0.5) / height as f32;
                let t = (((nx - x1) * dx + (ny - y1) * dy) / denominator).clamp(0., 1.);
                let (color, _) = gradient_at(&g.stops, t);
                let alpha = (color.3 as f32 * self.opacity).round() as u8;
                let i = (py as usize * width as usize + px as usize) * 4;
                let data = gradient.data_mut();
                data[i] = (color.0 as u16 * alpha as u16 / 255) as u8;
                data[i + 1] = (color.1 as u16 * alpha as u16 / 255) as u8;
                data[i + 2] = (color.2 as u16 * alpha as u16 / 255) as u8;
                data[i + 3] = alpha;
            }
        }
        self.pixmap.draw_pixmap(
            r.x.round() as i32,
            r.y.round() as i32,
            gradient.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            Some(&m),
        );
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        x: f32,
        y: f32,
        text: &str,
        color: Rgba,
        size: f32,
        family: FontFamily,
        weight: Weight,
        align: TextAlign,
        max: Option<f32>,
        ellipsis: bool,
        italic: bool,
        clip: Rect,
    ) {
        for ch in text.chars() {
            self.fonts.ensure_glyph(ch, family, weight);
        }
        let fonts = self.fonts.chain(family, weight);
        if fonts.is_empty() {
            return;
        }
        let mut text = text.to_string();
        if let Some(maxw) = max {
            let truncated = measure(&fonts, &text, size) > maxw;
            if truncated {
                let suffix = if ellipsis {
                    measure(&fonts, "\u{2026}", size)
                } else {
                    0.
                };
                let limit = (maxw - suffix).max(0.);
                let mut used = 0.;
                let mut end = 0;
                for (offset, ch) in text.char_indices() {
                    let advance = fonts
                        .iter()
                        .find(|f| f.lookup_glyph_index(ch) != 0)
                        .map_or(size * 0.6, |f| f.metrics(ch, size).advance_width);
                    if used + advance > limit {
                        break;
                    }
                    used += advance;
                    end = offset + ch.len_utf8();
                }
                text.truncate(end);
                if ellipsis && maxw >= suffix {
                    text.push('\u{2026}');
                }
            }
        }
        let width = measure(&fonts, &text, size);
        let mut pen = x - match align {
            TextAlign::Left => 0.,
            TextAlign::Center => width / 2.,
            TextAlign::Right => width,
        };
        let clip_left = clip.x.floor() as i32;
        let clip_top = clip.y.floor() as i32;
        let clip_right = (clip.x + clip.w).ceil() as i32;
        let clip_bottom = (clip.y + clip.h).ceil() as i32;
        let pixmap_width = self.pixmap.width() as i32;
        let pixmap_height = self.pixmap.height() as i32;
        for ch in text.chars() {
            let Some(font) = fonts
                .iter()
                .copied()
                .find(|f| f.lookup_glyph_index(ch) != 0)
            else {
                continue;
            };
            let key = GlyphCacheKey {
                ch,
                family: family as u8,
                weight: weight as u8,
                size: size.to_bits(),
            };
            if !self.glyph_cache.contains_key(&key) {
                if self.glyph_cache.len() >= GLYPH_CACHE_LIMIT
                    && let Some(expired) = self.glyph_cache_order.pop_front()
                {
                    self.glyph_cache.remove(&expired);
                }
                let (metrics, bitmap) = font.rasterize(ch, size);
                self.glyph_cache
                    .insert(key, GlyphBitmap { metrics, bitmap });
                self.glyph_cache_order.push_back(key);
            }
            let cached = self.glyph_cache.get(&key).expect("glyph was just cached");
            let metrics = &cached.metrics;
            let bitmap = &cached.bitmap;
            let gx = (pen + metrics.xmin as f32).round() as i32;
            let gy = (y - metrics.height as f32 - metrics.ymin as f32).round() as i32;
            if metrics.width > 0 && metrics.height > 0 {
                for yy in 0..metrics.height {
                    let py = gy + yy as i32;
                    if py < clip_top || py >= clip_bottom || py < 0 || py >= pixmap_height {
                        continue;
                    }
                    for xx in 0..metrics.width {
                        let shear = if italic {
                            ((metrics.height - yy) as f32 * 0.2).round() as i32
                        } else {
                            0
                        };
                        let px = gx + xx as i32 + shear;
                        if px < clip_left || px >= clip_right || px < 0 || px >= pixmap_width {
                            continue;
                        }
                        let coverage = bitmap[yy * metrics.width + xx] as f32 / 255.
                            * self.opacity
                            * color.3 as f32
                            / 255.;
                        if coverage <= 0. {
                            continue;
                        }
                        let a = (coverage * 255.).round() as u8;
                        let k = (py as usize * pixmap_width as usize + px as usize) * 4;
                        let data = self.pixmap.data_mut();
                        let inverse = 1. - coverage;
                        data[k] =
                            (color.0 as f32 * coverage + data[k] as f32 * inverse).round() as u8;
                        data[k + 1] = (color.1 as f32 * coverage + data[k + 1] as f32 * inverse)
                            .round() as u8;
                        data[k + 2] = (color.2 as f32 * coverage + data[k + 2] as f32 * inverse)
                            .round() as u8;
                        data[k + 3] = (a as f32 + data[k + 3] as f32 * inverse).round() as u8;
                    }
                }
            }
            pen += metrics.advance_width;
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_grid(
        &mut self,
        x: f32,
        y: f32,
        cw: f32,
        ch: f32,
        rows: &[Vec<Cell>],
        cursor: Option<Cursor>,
        clip: Rect,
    ) {
        let pixel_edge = |edge: f32, dpi: f32| (edge * dpi).round() / dpi;
        for (ri, row) in rows.iter().enumerate() {
            let yy = y + ri as f32 * ch;
            let mut col = 0;
            while col < row.len() {
                let c = &row[col];
                let bg = if c.inverse { Some(c.fg) } else { c.bg };
                let mut end = col + 1;
                while end < row.len() {
                    let next = &row[end];
                    let next_bg = if next.inverse { Some(next.fg) } else { next.bg };
                    if next_bg != bg {
                        break;
                    }
                    end += 1;
                }
                if let Some(bg) = bg {
                    let left = pixel_edge(x + col as f32 * cw, self.dpi);
                    let right = pixel_edge(x + end as f32 * cw, self.dpi);
                    let rect = Rect::new(left, yy, right - left, ch);
                    if rect.intersect(clip).is_some() {
                        self.fill_round(rect, Radii::default(), bg, clip)
                    }
                }
                col = end;
            }
            let mut ci = 0;
            while ci < row.len() {
                let c = &row[ci];
                let xx = x + ci as f32 * cw;
                let yy = y + ri as f32 * ch;
                if Rect::new(xx, yy, cw, ch).intersect(clip).is_none() {
                    ci += 1;
                    continue;
                }
                let fg = if c.inverse {
                    c.bg.unwrap_or(Rgba::rgb(20, 25, 28))
                } else {
                    c.fg
                };
                if c.ch.is_ascii() {
                    let mut end = ci + 1;
                    while end < row.len() {
                        let next = &row[end];
                        let next_fg = if next.inverse {
                            next.bg.unwrap_or(Rgba::rgb(20, 25, 28))
                        } else {
                            next.fg
                        };
                        if !next.ch.is_ascii()
                            || next_fg != fg
                            || next.bold != c.bold
                            || next.italic != c.italic
                            || next.underline != c.underline
                        {
                            break;
                        }
                        end += 1;
                    }
                    let mut text = String::with_capacity(end - ci);
                    text.extend(
                        row[ci..end]
                            .iter()
                            .map(|cell| if cell.ch == '\0' { ' ' } else { cell.ch }),
                    );
                    self.draw_text(
                        xx,
                        yy + ch * 0.78,
                        &text,
                        fg,
                        ch / 1.556,
                        FontFamily::Mono,
                        if c.bold {
                            Weight::Bold
                        } else {
                            Weight::Regular
                        },
                        TextAlign::Left,
                        None,
                        false,
                        c.italic,
                        clip,
                    );
                    if c.underline {
                        for underline_col in ci..end {
                            let ux = x + underline_col as f32 * cw;
                            self.fill_round(
                                Rect::new(ux, yy + ch - self.dpi, (cw - 1.).max(0.), self.dpi),
                                Radii::default(),
                                fg,
                                clip,
                            );
                        }
                    }
                    ci = end;
                    continue;
                }
                let glyph = c.ch.to_string();
                self.fonts.ensure_glyph(
                    c.ch,
                    FontFamily::Mono,
                    if c.bold {
                        Weight::Bold
                    } else {
                        Weight::Regular
                    },
                );
                let chain = self.fonts.chain(
                    FontFamily::Mono,
                    if c.bold {
                        Weight::Bold
                    } else {
                        Weight::Regular
                    },
                );
                let nominal = ch / 1.556;
                let advance = chain
                    .iter()
                    .find(|font| font.lookup_glyph_index(c.ch) != 0)
                    .map_or(nominal * 0.6, |font| {
                        font.metrics(c.ch, nominal).advance_width
                    });
                let glyph_size = if advance > cw && advance > 0. {
                    nominal * cw / advance
                } else {
                    nominal
                };
                self.draw_text(
                    xx,
                    yy + ch * 0.78,
                    &glyph,
                    fg,
                    glyph_size,
                    FontFamily::Mono,
                    if c.bold {
                        Weight::Bold
                    } else {
                        Weight::Regular
                    },
                    TextAlign::Left,
                    None,
                    false,
                    c.italic,
                    clip,
                );
                if c.underline {
                    self.fill_round(
                        Rect::new(xx, yy + ch - self.dpi, (cw - 1.).max(0.), self.dpi),
                        Radii::default(),
                        fg,
                        clip,
                    )
                }
                ci += 1;
            }
        }
        if let Some(cur) = cursor {
            let xx = x + cur.col as f32 * cw;
            let yy = y + cur.row as f32 * ch;
            self.fill_round(
                Rect::new(xx, yy, 2. * self.dpi, ch),
                Radii::default(),
                cur.color,
                clip,
            )
        }
    }
    fn draw_icon(
        &mut self,
        name: &str,
        x: f32,
        y: f32,
        size: f32,
        override_color: Option<Rgba>,
        clip: Rect,
    ) {
        if !x.is_finite() || !y.is_finite() || !size.is_finite() || size <= 0. || size > 8192. {
            return;
        }
        let Some(path) = self.icons.get(name) else {
            return;
        };
        let Ok(svg) = fs::read_to_string(path) else {
            return;
        };
        let view = parse_viewbox(&svg).unwrap_or((0., 0., 24., 24.));
        let scale = size / view.2.max(view.3);
        let t = Transform::from_scale(scale, scale)
            .post_translate(x - view.0 * scale, y - view.1 * scale);
        let mut paint = Paint::default();
        let col = override_color.unwrap_or_else(|| {
            let value = find_attr(&svg, "stroke")
                .or_else(|| find_attr(&svg, "fill"))
                .unwrap_or("#BEC7CA");
            if value == "currentColor" || value == "none" || value.starts_with("url(") {
                Rgba::rgb(190, 199, 202)
            } else {
                parse_hex(value)
            }
        });
        paint.set_color(mult_alpha(col, self.opacity).color());
        let m = self.cached_clip_mask(clip);
        if svg.contains("linearGradient") {
            let Some(data) = attr(&svg, "d") else { return };
            let Ok(p) = parse_path(data) else { return };
            let stops = vec![
                (0., Rgba::rgb(0, 185, 92)),
                (0.35, Rgba::rgb(251, 188, 4)),
                (0.62, Rgba::rgb(252, 65, 61)),
                (1., Rgba::rgb(49, 134, 255)),
            ];
            let grad = Gradient {
                from: (0., 0.),
                to: (1., 1.),
                stops,
            };
            let bounds = p.bounds();
            let icon_bounds = Rect::new(
                x + (bounds.left() - view.0) * scale,
                y + (bounds.top() - view.1) * scale,
                bounds.width() * scale,
                bounds.height() * scale,
            );
            self.fill_gradient(icon_bounds, &grad, &p, t, clip)
        } else {
            let root_tag = svg
                .find("<svg")
                .and_then(|start| svg[start..].find('>').map(|end| &svg[start..start + end]))
                .unwrap_or(&svg);
            for (tag, element) in tag_elements_in_order(&svg) {
                draw_svg_shape(
                    &mut self.pixmap,
                    tag,
                    &element,
                    root_tag,
                    override_color,
                    self.opacity,
                    t,
                    m.as_deref(),
                );
            }
        }
    }
    fn cached_clip_mask(&mut self, clip: Rect) -> Option<Arc<tiny_skia::Mask>> {
        if is_full_clip(clip, self.pixmap.width(), self.pixmap.height()) {
            return None;
        }
        let key = [
            clip.x.to_bits(),
            clip.y.to_bits(),
            clip.w.to_bits(),
            clip.h.to_bits(),
        ];
        let width = self.pixmap.width();
        let height = self.pixmap.height();
        Some(
            self.clip_masks
                .entry(key)
                .or_insert_with(|| Arc::new(mask_for(width, height, clip)))
                .clone(),
        )
    }
}

fn mult_alpha(c: Rgba, a: f32) -> Rgba {
    Rgba(c.0, c.1, c.2, (c.3 as f32 * a).round() as u8)
}
fn scale_rect(r: Rect, s: f32) -> Rect {
    Rect::new(r.x * s, r.y * s, r.w * s, r.h * s)
}
fn valid_rect(r: Rect) -> bool {
    r.x.is_finite()
        && r.y.is_finite()
        && r.w.is_finite()
        && r.h.is_finite()
        && r.w > 0.
        && r.h > 0.
        && r.x.abs() < 1.0e7
        && r.y.abs() < 1.0e7
        && r.w < 1.0e7
        && r.h < 1.0e7
}
fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let right = (a.x + a.w).max(b.x + b.w);
    let bottom = (a.y + a.h).max(b.y + b.h);
    Rect::new(x, y, right - x, bottom - y)
}
fn contains(outer: Rect, inner: Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.w <= outer.x + outer.w
        && inner.y + inner.h <= outer.y + outer.h
}
fn command_is_finite(c: &Command) -> bool {
    match c {
        Command::Rect {
            rect,
            radii,
            stroke,
            shadow,
            ..
        } => {
            valid_rect(*rect)
                && [radii.tl, radii.tr, radii.br, radii.bl]
                    .iter()
                    .all(|v| v.is_finite())
                && stroke.is_none_or(|s| s.width.is_finite() && s.width >= 0.)
                && shadow.is_none_or(|(x, y, b, _)| {
                    x.is_finite() && y.is_finite() && b.is_finite() && b >= 0.
                })
        }
        Command::GradientRect { rect, gradient, .. } => {
            valid_rect(*rect)
                && gradient.from.0.is_finite()
                && gradient.from.1.is_finite()
                && gradient.to.0.is_finite()
                && gradient.to.1.is_finite()
                && gradient.stops.len() >= 2
        }
        Command::Line {
            x1,
            y1,
            x2,
            y2,
            width,
            ..
        } => [*x1, *y1, *x2, *y2, *width].iter().all(|v| v.is_finite()) && *width > 0.,
        Command::Ring {
            cx,
            cy,
            r,
            width,
            start,
            sweep,
            ..
        } => {
            [*cx, *cy, *r, *width, *start, *sweep]
                .iter()
                .all(|v| v.is_finite())
                && *r >= 0.
                && *width > 0.
        }
        Command::Text {
            x,
            y,
            text,
            size,
            max_width,
            ..
        } => {
            x.is_finite()
                && y.is_finite()
                && size.is_finite()
                && *size > 0.
                && text.len() <= 65_536
                && max_width.is_none_or(|w| w.is_finite() && w >= 0.)
        }
        Command::Icon { x, y, size, .. } => {
            x.is_finite() && y.is_finite() && size.is_finite() && *size > 0.
        }
        Command::TermGrid {
            x,
            y,
            cell_w,
            cell_h,
            rows,
            ..
        } => {
            [*x, *y, *cell_w, *cell_h].iter().all(|v| v.is_finite())
                && *cell_w > 0.
                && *cell_h > 0.
                && rows.len() < 100_000
        }
        Command::PushClip(r) => valid_rect(*r),
        Command::PopClip | Command::Opacity(_) => true,
    }
}
fn radii_scaled(r: Radii, s: f32) -> Radii {
    Radii {
        tl: r.tl * s,
        tr: r.tr * s,
        br: r.br * s,
        bl: r.bl * s,
    }
}
fn command_bounds(c: &Command) -> Option<Rect> {
    match c {
        Command::Rect {
            rect,
            stroke,
            shadow,
            ..
        } => {
            let o = stroke.map_or(0., |s| s.width / 2.);
            let mut r = Rect::new(rect.x - o, rect.y - o, rect.w + 2. * o, rect.h + 2. * o);
            if let Some((dx, dy, b, _)) = shadow {
                r = union(
                    r,
                    Rect::new(
                        rect.x + dx - b / 3.,
                        rect.y + dy - b / 3.,
                        rect.w + 2. * b / 3.,
                        rect.h + 2. * b / 3.,
                    ),
                );
            }
            Some(r)
        }
        Command::GradientRect { rect, .. } => Some(*rect),
        Command::Line {
            x1,
            y1,
            x2,
            y2,
            width,
            ..
        } => Some(Rect::new(
            x1.min(*x2) - width,
            y1.min(*y2) - width,
            (x2 - x1).abs() + 2. * width,
            (y2 - y1).abs() + 2. * width,
        )),
        Command::Ring {
            cx, cy, r, width, ..
        } => Some(Rect::new(
            cx - r - width,
            cy - r - width,
            2. * (r + width),
            2. * (r + width),
        )),
        Command::Text {
            x,
            y,
            text,
            size,
            max_width,
            align,
            ..
        } => {
            let width = max_width
                .unwrap_or(text.chars().count() as f32 * size)
                .max(text.chars().count() as f32 * size * 0.6);
            let left = match align {
                TextAlign::Left => *x,
                TextAlign::Center => *x - width / 2.,
                TextAlign::Right => *x - width,
            };
            Some(Rect::new(
                left - size * 0.25,
                *y - size * 1.5,
                width + size * 0.5,
                size * 1.8,
            ))
        }
        Command::Icon { x, y, size, .. } => Some(Rect::new(*x, *y, *size, *size)),
        Command::TermGrid {
            x,
            y,
            cell_w,
            cell_h,
            rows,
            ..
        } => Some(Rect::new(
            *x,
            *y,
            rows.iter().map(Vec::len).max().unwrap_or(0) as f32 * cell_w,
            rows.len() as f32 * cell_h,
        )),
        Command::PushClip(r) => Some(*r),
        Command::PopClip | Command::Opacity(_) => None,
    }
}
fn ts_rect(r: Rect) -> tiny_skia::Rect {
    tiny_skia::Rect::from_xywh(r.x, r.y, r.w.max(0.01), r.h.max(0.01))
        .unwrap_or_else(|| tiny_skia::Rect::from_xywh(0., 0., 0.01, 0.01).unwrap())
}
fn mask_for(w: u32, h: u32, r: Rect) -> tiny_skia::Mask {
    let mut m = tiny_skia::Mask::new(w, h).unwrap();
    let rect = ts_rect(r);
    let mut b = PathBuilder::new();
    b.push_rect(rect);
    m.fill_path(
        &b.finish().unwrap(),
        FillRule::Winding,
        false,
        Transform::identity(),
    );
    m
}
fn is_full_clip(r: Rect, width: u32, height: u32) -> bool {
    r.x <= 0. && r.y <= 0. && r.x + r.w >= width as f32 && r.y + r.h >= height as f32
}
fn round_path(r: Rect, ra: Radii) -> Option<tiny_skia::Path> {
    let mut b = PathBuilder::new();
    let x = r.x;
    let y = r.y;
    let rr = r.x + r.w;
    let bb = r.y + r.h;
    let (tl, tr, br, bl) = (
        ra.tl.max(0.).min(r.w / 2.).min(r.h / 2.),
        ra.tr.max(0.).min(r.w / 2.).min(r.h / 2.),
        ra.br.max(0.).min(r.w / 2.).min(r.h / 2.),
        ra.bl.max(0.).min(r.w / 2.).min(r.h / 2.),
    );
    b.move_to(x + tl, y);
    b.line_to(rr - tr, y);
    b.quad_to(rr, y, rr, y + tr);
    b.line_to(rr, bb - br);
    b.quad_to(rr, bb, rr - br, bb);
    b.line_to(x + bl, bb);
    b.quad_to(x, bb, x, bb - bl);
    b.line_to(x, y + tl);
    b.quad_to(x, y, x + tl, y);
    b.close();
    b.finish()
}
fn arc_path(cx: f32, cy: f32, r: f32, start: f32, sweep: f32) -> Option<tiny_skia::Path> {
    let mut b = PathBuilder::new();
    let n = (sweep.abs() / 6.).ceil().max(1.) as usize;
    for i in 0..=n {
        let a = (start + sweep * i as f32 / n as f32).to_radians();
        let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
        if i == 0 {
            b.move_to(x, y)
        } else {
            b.line_to(x, y)
        }
    }
    b.finish()
}
fn measure(fonts: &[&Font], s: &str, size: f32) -> f32 {
    s.chars()
        .map(|c| {
            fonts
                .iter()
                .find(|f| f.lookup_glyph_index(c) != 0)
                .map_or(size * 0.6, |f| f.metrics(c, size).advance_width)
        })
        .sum()
}
fn gradient_at(stops: &[(f32, Rgba)], t: f32) -> (Rgba, Rgba) {
    if stops.len() < 2 {
        return (Rgba::rgb(0, 0, 0), Rgba::rgb(0, 0, 0));
    }
    for pair in stops.windows(2) {
        if t <= pair[1].0 {
            let f = ((t - pair[0].0) / (pair[1].0 - pair[0].0)).clamp(0., 1.);
            return (interpolate(pair[0].1, pair[1].1, f), pair[1].1);
        }
    }
    (stops.last().unwrap().1, stops.last().unwrap().1)
}
fn interpolate(a: Rgba, b: Rgba, t: f32) -> Rgba {
    Rgba(
        (a.0 as f32 + (b.0 as f32 - a.0 as f32) * t) as u8,
        (a.1 as f32 + (b.1 as f32 - a.1 as f32) * t) as u8,
        (a.2 as f32 + (b.2 as f32 - a.2 as f32) * t) as u8,
        (a.3 as f32 + (b.3 as f32 - a.3 as f32) * t).round() as u8,
    )
}
fn attr<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!(" {key}=\"");
    let p = s.find(&needle)? + needle.len();
    let e = s[p..].find('"')?;
    Some(&s[p..p + e])
}
fn find_attr<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let mut offset = 0;
    while let Some(found) = s[offset..].find(key) {
        let start = offset + found;
        let before_ok = start == 0 || s.as_bytes()[start - 1].is_ascii_whitespace();
        let mut p = start + key.len();
        while p < s.len() && s.as_bytes()[p].is_ascii_whitespace() {
            p += 1;
        }
        if before_ok && s.as_bytes().get(p) == Some(&b'=') {
            p += 1;
            while p < s.len() && s.as_bytes()[p].is_ascii_whitespace() {
                p += 1;
            }
            if let Some(&quote @ (b'\'' | b'"')) = s.as_bytes().get(p) {
                p += 1;
                if let Some(end) = s.as_bytes()[p..].iter().position(|&ch| ch == quote) {
                    return Some(&s[p..p + end]);
                }
            }
        }
        offset = start + key.len();
        if offset >= s.len() {
            break;
        }
    }
    None
}
fn tag_elements_in_order(svg: &str) -> Vec<(&str, String)> {
    let mut remaining = svg;
    let mut found = Vec::new();
    while let Some(start) = remaining.find('<') {
        remaining = &remaining[start + 1..];
        let Some(end) = remaining.find('>') else {
            break;
        };
        let element = &remaining[..end];
        let tag = element.split_whitespace().next().unwrap_or("");
        if matches!(tag, "path" | "circle" | "rect") {
            found.push((tag, format!("<{element}>")));
        }
        remaining = &remaining[end + 1..];
    }
    found
}

fn svg_color(value: &str) -> Rgba {
    if value == "currentColor" || value == "none" || value.starts_with("url(") {
        Rgba::rgb(190, 199, 202)
    } else {
        parse_hex(value)
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_svg_shape(
    pixmap: &mut Pixmap,
    tag: &str,
    element: &str,
    root: &str,
    override_color: Option<Rgba>,
    opacity: f32,
    transform: Transform,
    mask: Option<&tiny_skia::Mask>,
) {
    let inherited = |key| find_attr(element, key).or_else(|| find_attr(root, key));
    let fill = inherited("fill").unwrap_or("#BEC7CA");
    let stroke = inherited("stroke");
    let stroke_mode = fill == "none" && stroke.is_some();
    let color = override_color.unwrap_or_else(|| {
        if stroke_mode {
            svg_color(stroke.unwrap())
        } else {
            svg_color(fill)
        }
    });
    let mut paint = Paint::default();
    paint.set_color(mult_alpha(color, opacity).color());
    let path = match tag {
        "path" => find_attr(element, "d").and_then(|data| parse_path(data).ok()),
        "circle" => {
            let values = ["cx", "cy", "r"]
                .map(|key| find_attr(element, key).and_then(|value| value.parse::<f32>().ok()));
            if let [Some(cx), Some(cy), Some(radius)] = values {
                let mut builder = PathBuilder::new();
                builder.push_circle(cx, cy, radius);
                builder.finish()
            } else {
                None
            }
        }
        "rect" => {
            let number = |key| find_attr(element, key).and_then(|value| value.parse::<f32>().ok());
            if let (Some(x), Some(y), Some(w), Some(h)) =
                (number("x"), number("y"), number("width"), number("height"))
            {
                let radius = number("rx").unwrap_or(0.);
                round_path(
                    Rect::new(x, y, w, h),
                    Radii {
                        tl: radius,
                        tr: radius,
                        br: radius,
                        bl: radius,
                    },
                )
            } else {
                None
            }
        }
        _ => None,
    };
    let Some(path) = path else { return };
    if stroke_mode {
        let width = inherited("stroke-width")
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(1.);
        let line_cap = if inherited("stroke-linecap") == Some("round") {
            LineCap::Round
        } else {
            LineCap::Butt
        };
        let line_join = if inherited("stroke-linejoin") == Some("round") {
            LineJoin::Round
        } else {
            LineJoin::Miter
        };
        pixmap.stroke_path(
            &path,
            &paint,
            &Stroke {
                width,
                line_cap,
                line_join,
                ..Stroke::default()
            },
            transform,
            mask,
        );
    } else {
        pixmap.fill_path(&path, &paint, FillRule::Winding, transform, mask);
    }
}
fn parse_viewbox(s: &str) -> Option<(f32, f32, f32, f32)> {
    let v = find_attr(s, "viewBox")?;
    let mut i = v.split_whitespace().map(str::parse::<f32>);
    Some((
        i.next()?.ok()?,
        i.next()?.ok()?,
        i.next()?.ok()?,
        i.next()?.ok()?,
    ))
}
fn parse_hex(s: &str) -> Rgba {
    let t = s.trim_start_matches('#');
    if t.len() == 6 {
        Rgba::rgb(
            u8::from_str_radix(&t[0..2], 16).unwrap_or(200),
            u8::from_str_radix(&t[2..4], 16).unwrap_or(200),
            u8::from_str_radix(&t[4..6], 16).unwrap_or(200),
        )
    } else {
        Rgba::rgb(200, 200, 200)
    }
}
// Supports the path commands present in assets/icons, including SVG elliptical arcs.
fn parse_path(d: &str) -> Result<tiny_skia::Path, ()> {
    let mut b = PathBuilder::new();
    let bytes = d.as_bytes();
    let mut i = 0;
    let mut cmd = b'M';
    let (mut x, mut y, mut sx, mut sy) = (0f32, 0f32, 0f32, 0f32);
    let (mut last_cx, mut last_cy) = (0f32, 0f32);
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i].is_ascii_alphabetic() {
            cmd = bytes[i];
            i += 1
        }
        let rel = cmd.is_ascii_lowercase();
        let upper = cmd.to_ascii_uppercase();
        if upper == b'Z' {
            b.close();
            x = sx;
            y = sy;
            cmd = if rel { b'l' } else { b'L' };
            continue;
        }
        let num = |i: &mut usize| -> Result<f32, ()> {
            while *i < bytes.len() && (bytes[*i].is_ascii_whitespace() || bytes[*i] == b',') {
                *i += 1
            }
            let st = *i;
            if *i < bytes.len() && (bytes[*i] == b'-' || bytes[*i] == b'+') {
                *i += 1
            }
            while *i < bytes.len() && bytes[*i].is_ascii_digit() {
                *i += 1
            }
            if *i < bytes.len() && bytes[*i] == b'.' {
                *i += 1;
                while *i < bytes.len() && bytes[*i].is_ascii_digit() {
                    *i += 1
                }
            }
            if *i < bytes.len() && (bytes[*i] == b'e' || bytes[*i] == b'E') {
                *i += 1;
                if *i < bytes.len() && (bytes[*i] == b'-' || bytes[*i] == b'+') {
                    *i += 1
                }
                while *i < bytes.len() && bytes[*i].is_ascii_digit() {
                    *i += 1
                }
            }
            std::str::from_utf8(&bytes[st..*i])
                .map_err(|_| ())?
                .parse()
                .map_err(|_| ())
        };
        match upper {
            b'M' | b'L' => {
                let mut a = num(&mut i)?;
                let mut z = num(&mut i)?;
                if rel {
                    a += x;
                    z += y
                }
                if upper == b'M' {
                    b.move_to(a, z);
                    sx = a;
                    sy = z;
                    cmd = if rel { b'l' } else { b'L' }
                } else {
                    b.line_to(a, z)
                }
                x = a;
                y = z
            }
            b'H' => {
                let mut a = num(&mut i)?;
                if rel {
                    a += x
                }
                x = a;
                b.line_to(x, y)
            }
            b'V' => {
                let mut a = num(&mut i)?;
                if rel {
                    a += y
                }
                y = a;
                b.line_to(x, y)
            }
            b'C' => {
                let (mut a, mut z, mut c, mut e, mut f, mut g) = (
                    num(&mut i)?,
                    num(&mut i)?,
                    num(&mut i)?,
                    num(&mut i)?,
                    num(&mut i)?,
                    num(&mut i)?,
                );
                if rel {
                    a += x;
                    z += y;
                    c += x;
                    e += y;
                    f += x;
                    g += y
                }
                b.cubic_to(a, z, c, e, f, g);
                last_cx = c;
                last_cy = e;
                x = f;
                y = g
            }
            b'S' => {
                let (mut c, mut e, mut f, mut g) =
                    (num(&mut i)?, num(&mut i)?, num(&mut i)?, num(&mut i)?);
                if rel {
                    c += x;
                    e += y;
                    f += x;
                    g += y;
                }
                let a = 2. * x - last_cx;
                let z = 2. * y - last_cy;
                b.cubic_to(a, z, c, e, f, g);
                last_cx = c;
                last_cy = e;
                x = f;
                y = g;
            }
            b'A' => {
                let rx = num(&mut i)?.abs();
                let ry = num(&mut i)?.abs();
                let rotation = num(&mut i)?.to_radians();
                let large = num(&mut i)? != 0.;
                let sweep = num(&mut i)? != 0.;
                let (mut ex, mut ey) = (num(&mut i)?, num(&mut i)?);
                if rel {
                    ex += x;
                    ey += y;
                }
                append_svg_arc(&mut b, x, y, rx, ry, rotation, large, sweep, ex, ey);
                x = ex;
                y = ey;
            }
            b'Q' => {
                let (mut a, mut z, mut c, mut e) =
                    (num(&mut i)?, num(&mut i)?, num(&mut i)?, num(&mut i)?);
                if rel {
                    a += x;
                    z += y;
                    c += x;
                    e += y
                }
                b.quad_to(a, z, c, e);
                x = c;
                y = e
            }
            _ => return Err(()),
        }
    }
    b.finish().ok_or(())
}

#[allow(clippy::too_many_arguments)]
fn append_svg_arc(
    path: &mut PathBuilder,
    x1: f32,
    y1: f32,
    mut rx: f32,
    mut ry: f32,
    phi: f32,
    large_arc: bool,
    sweep: bool,
    x2: f32,
    y2: f32,
) {
    if rx == 0. || ry == 0. || (x1 == x2 && y1 == y2) {
        path.line_to(x2, y2);
        return;
    }
    let (sin_phi, cos_phi) = phi.sin_cos();
    let dx = (x1 - x2) / 2.;
    let dy = (y1 - y2) / 2.;
    let xp = cos_phi * dx + sin_phi * dy;
    let yp = -sin_phi * dx + cos_phi * dy;
    let lambda = xp * xp / (rx * rx) + yp * yp / (ry * ry);
    if lambda > 1. {
        let scale = lambda.sqrt();
        rx *= scale;
        ry *= scale;
    }
    let numerator = (rx * rx * ry * ry - rx * rx * yp * yp - ry * ry * xp * xp).max(0.);
    let denominator = (rx * rx * yp * yp + ry * ry * xp * xp).max(f32::MIN_POSITIVE);
    let sign = if large_arc == sweep { -1. } else { 1. };
    let factor = sign * (numerator / denominator).sqrt();
    let cxp = factor * rx * yp / ry;
    let cyp = factor * -ry * xp / rx;
    let cx = cos_phi * cxp - sin_phi * cyp + (x1 + x2) / 2.;
    let cy = sin_phi * cxp + cos_phi * cyp + (y1 + y2) / 2.;
    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    let ux = (xp - cxp) / rx;
    let uy = (yp - cyp) / ry;
    let vx = (-xp - cxp) / rx;
    let vy = (-yp - cyp) / ry;
    let start = angle(1., 0., ux, uy);
    let mut delta = angle(ux, uy, vx, vy);
    if !sweep && delta > 0. {
        delta -= std::f32::consts::TAU;
    } else if sweep && delta < 0. {
        delta += std::f32::consts::TAU;
    }
    let segments = (delta.abs() / (std::f32::consts::PI / 12.)).ceil().max(1.) as usize;
    for n in 1..=segments {
        let theta = start + delta * n as f32 / segments as f32;
        let (sin_theta, cos_theta) = theta.sin_cos();
        let px = cx + cos_phi * rx * cos_theta - sin_phi * ry * sin_theta;
        let py = cy + sin_phi * rx * cos_theta + cos_phi * ry * sin_theta;
        path.line_to(px, py);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn turkish_text_and_fallback_fonts_load() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut f = Fonts::load(&root);
        assert!(!f.ui.is_empty());
        for ch in ['\u{23bf}', '\u{2442}', '\u{273b}', '\u{25cf}', '\u{23fa}'] {
            f.ensure_glyph(ch, FontFamily::Mono, Weight::Regular);
        }
        assert!(
            measure(
                &f.chain(FontFamily::Ui, Weight::Regular),
                "\u{011f}\u{00fc}\u{015f}i\u{00f6}\u{00e7} \u{011e}\u{00dc}\u{015e}\u{0130}\u{00d6}\u{00c7}",
                14.
            ) > 0.
        );
        assert!(!f.fallback_fonts.is_empty())
    }
    #[test]
    fn path_parser_handles_relative_and_curves() {
        assert!(parse_path("M1 1 l5 0 C 7 1 7 3 8 4 Z").is_ok())
    }
    #[test]
    fn brand_svg_paths_parse() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/icons");
        for name in ["claude.svg", "codex.svg", "agy.svg"] {
            let svg = fs::read_to_string(root.join(name)).unwrap();
            assert!(parse_path(attr(&svg, "d").unwrap()).is_ok(), "{name}");
        }
    }
    #[test]
    fn svg_attribute_name_matches_whole_token() {
        let svg = r#"<rect stroke-width="7" width = '23' height="9"/>"#;
        assert_eq!(find_attr(svg, "width"), Some("23"));
        assert_eq!(find_attr(svg, "stroke-width"), Some("7"));
        assert_eq!(find_attr(svg, "height"), Some("9"));
    }
    #[test]
    fn damage_rect_intersection() {
        assert_eq!(
            Rect::new(0., 0., 5., 5.).intersect(Rect::new(4., 4., 5., 5.)),
            Some(Rect::new(4., 4., 1., 1.))
        )
    }

    #[test]
    fn adjacent_terminal_cell_backgrounds_have_no_fractional_dpi_seams() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut painter = CpuPainter::new(80, 40, 1.25, root);
        let mut list = DisplayList::default();
        list.push(Command::TermGrid {
            x: 2.3,
            y: 2.0,
            cell_w: 8.1,
            cell_h: 18.0,
            rows: vec![
                [
                    vec![
                        Cell {
                            ch: ' ',
                            fg: Rgba::rgb(255, 255, 255),
                            bg: Some(Rgba::rgb(210, 30, 40)),
                            bold: false,
                            italic: false,
                            underline: false,
                            inverse: false,
                        };
                        2
                    ],
                    vec![
                        Cell {
                            ch: ' ',
                            fg: Rgba::rgb(210, 30, 40),
                            bg: Some(Rgba::rgb(255, 255, 255)),
                            bold: false,
                            italic: false,
                            underline: false,
                            inverse: true,
                        };
                        3
                    ],
                ]
                .concat(),
            ],
            cursor: None,
        });
        painter.render(&list, &Damage::full(64.0, 32.0));
        let pixels = painter.pixels();
        let y = (11.0f32 * 1.25).round() as usize;
        let left = (2.3f32 * 1.25).round() as usize;
        let right = ((2.3f32 + 5.0 * 8.1) * 1.25).round() as usize;
        let expected = &pixels.data()[(y * pixels.width() as usize + left + 1) * 4..][..4];
        for x in left + 1..right - 1 {
            let pixel = &pixels.data()[(y * pixels.width() as usize + x) * 4..][..4];
            assert_eq!(pixel, expected, "background seam at physical x={x}");
        }
    }

    #[test]
    fn painter_resize_replaces_surface_without_reloading_fonts() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut painter = CpuPainter::new(16, 16, 1.0, root);
        painter.warm_up();
        painter.resize(40, 24, 1.5);
        assert_eq!(
            (painter.pixels().width(), painter.pixels().height()),
            (40, 24)
        );
        assert_eq!(painter.dpi, 1.5);
        assert!(painter.fonts.loaded_bytes > 0);
    }
}
