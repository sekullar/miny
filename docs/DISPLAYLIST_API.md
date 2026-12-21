# DisplayList API (ade-core)

`ade-core` turns logical-pixel drawing commands into a CPU-rendered `tiny-skia::Pixmap`. It has no window, GPU, event loop, or terminal process dependency. The caller owns the display list and sends changed regions to `CpuPainter::render`.

## Coordinates and colors

- All `Rect`, line, ring, text, icon, and terminal-grid coordinates are logical pixels (`f32`). `CpuPainter::new(width, height, dpi, project_root)` takes physical pixel dimensions and a DPI multiplier. For a 1600×960 logical surface at 2×, allocate 3200×1920 and pass `dpi = 2.0`.
- Colors are `Rgba(r, g, b, a)` with 8-bit sRGB channels. Use `Rgba::rgb(r,g,b)` for opaque colors. The surface is premultiplied RGBA.
- `Radii` specifies each corner independently; a uniform corner radius repeats the value in all four fields. Negative radii are clamped to zero by the path builder.

## Commands

`DisplayList.commands` preserves painter's order. The public `Command` variants are:

| Variant | Fields and behavior |
|---|---|
| `Rect` | `rect`, `color`, per-corner `radii`, optional `StrokeStyle`, optional light shadow `(dx,dy,blur,color)`. The shadow is a low-cost three-layer approximation; `blur` controls expansion and is not a Gaussian blur radius. There is no spread parameter, so negative CSS shadow spread cannot be represented. |
| `Line` | endpoints, color and logical width; round caps and joins. |
| `Ring` | center, radius, width, start angle and sweep in degrees, color, optional round cap. Positive angles move clockwise on the image surface. A full circle uses a 360° sweep. |
| `Text` | baseline at `(x,y)`, UTF-8 `text`, color, logical `size`, `FontFamily`, `Weight`, `TextAlign`, optional max width and ellipsis flag. Rendering is per glyph (no shaping, kerning, or bidi). If `max_width` is exceeded, glyphs are removed until the text fits; with `ellipsis=true`, a `…` is appended. |
| `Icon` | SVG filename stem, position, square logical size, optional single-color override. Use names from `assets/icons` without `.svg`: `claude`, `codex`, `agy`, `miny-logo`, `plus`, `search`, `folder`, `ram`, `settings`, `branch`, `info`, `alert`, `tab-close`, `badge-x`, `win-minimize`, `win-maximize`, `win-close`, `file-read`, `edit`, `result-return`, `chevron-right`. |
| `PushClip` / `PopClip` | Intersect subsequent commands with a logical rectangle; clips nest and may not be popped below the initial clip. |
| `Opacity` | Sets the opacity for subsequent commands, clamped to [0,1], until another opacity command or the next damage region. |
| `GradientRect` | A rounded rectangle filled with a `Gradient { from, to, stops }`; endpoints are normalized to its bounds and stops are `(0..1, Rgba)` pairs. |
| `TermGrid` | Terminal rows: origin, cell dimensions, rows of `Cell { ch, fg, bg, bold, italic, underline, inverse }`, and an optional 2-logical-pixel vertical cursor bar. Adjacent cells with the same effective background are filled as one row rectangle; horizontal edges are snapped to physical pixels at the current DPI to prevent fractional-cell seams. Compatible ASCII glyphs are drawn as a row run. Cell glyphs use the terminal line-height ratio 1.556; a glyph wider than its cell is scaled down to fit. Underline thickness scales with DPI. |

The SVG reader uses a small local parser, avoiding new SVG-engine dependencies. It supports the SVG path commands found in the checked-in icon set (`M/L/H/V/C/S/Q/A/Z`, relative and absolute), fill, basic root stroke styling, circles, and rectangles; agy uses its four-stop linear gradient. Unsupported SVG constructs are skipped. SVG files are loaded from `<project_root>/assets/icons`.

## Text and font fallback

When present, the checked-in static Figtree Regular and SemiBold faces are loaded and used for `Weight::Regular` (400) and both `Weight::Medium` and `Weight::Bold` (600). Medium and Bold therefore render identically; no 500 or 700 face is available. `fontdue` does not select a variable-font `wght` axis, so the variable font is used only when the static pair is absent. Mono Regular and Bold use the checked-in JetBrains Mono static faces. System fallback fonts are loaded only when a rendered character is missing from project fonts. Terminal/math symbols try Segoe UI Symbol, common emoji try Segoe UI Emoji, and other symbols try Segoe UI Symbol followed by Segoe UI under `C:\Windows\Fonts`. Loaded fallback faces are shared between painters and missing lookups are cached. Rasterized glyph bitmaps are cached per painter with a 2,048-entry FIFO limit. `FontFamily::Symbol` and `FontFamily::Emoji` do not currently select a separate primary project font; fallback is chosen by code point. This requires no downloaded assets.

Text coordinates use a baseline, not the top edge. Fontdue raster metrics position each glyph at `baseline - (ymin + bitmap_height)`. `TextMetrics { width, height, baseline }` and `CpuPainter::measure_text(text, size, family, weight)` use logical pixels; the struct documentation agrees. Measurement includes loaded fallback-font metrics and covers one unshaped line. Text is rasterized one code point at a time; complex-script shaping (including Arabic/Indic), combining-mark positioning, ligatures, and bidirectional layout are not implemented. Turkish Latin letters and requested fallback symbols are covered by tests. A first missing glyph can synchronously load and parse a system font; call `warm_up()` during startup to preload the common terminal/status symbols before interactive frames. It is not an asynchronous operation.

## Damage and retained frames

`CpuPainter` owns and retains its pixmap. A full first frame should use `Damage::full(logical_width, logical_height)`. On updates, add only the logical rectangles that changed with `Damage::add(rect)` or fill `Damage.rects` directly. The painter scales each damaged rectangle by DPI, rounds physical pixel edges outward, clears that area to `DisplayList.background`, then replays intersecting commands in painter order. `Damage::default()` has no rectangles and therefore does no work. Text or a cell that crosses a damage boundary is clipped to the damaged pixels. Randomized damage replay permits edge differences of at most **2/255 per channel** (the regression test uses the same limit); exact pixel equality is not guaranteed at fractional DPI.

When a changed command overlaps a region containing older pixels, include the complete old and new command bounds in damage; the painter does not compare old and new display lists or infer erased areas. For terminal output, damage only the changed rows and include the full row width and height.

## Invalid inputs and limitations

Zero-sized surfaces are allocated as 1×1. Invalid DPI falls back to 1.0; non-finite or non-positive geometry and text sizes are skipped. Text input is capped at 65,536 UTF-8 bytes per command; longer commands and measurements are silently skipped/return zero metrics. The constructor does not return `Result`; it falls back to a 1×1 pixmap if the requested allocation fails. Extremely large dimensions (for example 40,000×40,000) also fall back silently, so callers must validate requested dimensions themselves. Unsupported SVG elements, missing icons, fonts, and glyphs are silently skipped. `CpuPainter::resize(width, height, dpi)` replaces the retained pixmap and updates DPI while keeping loaded fonts and icon paths; render a full frame after resizing. System font data is shared process-wide, but a resized surface still allocates its pixmap.

Release sample measurements on the audit machine (19 Dec 2026) were 9.477 ms full / 0.004 ms 10×10 / 3.888 ms row at 1×, and 22.274 ms full / 0.003 ms 10×10 / 9.519 ms row at 2×. The sample 10×10 damage is below 0.1% of full-frame time, but row damage was 41% and 43%. Timings varied between runs. Complex clipped paths, strokes, and rounded corners can still trigger full-surface masks and may cost more than a full render. Benchmark the target scene.

Memory must be treated as a measured process cost. On the same Windows machine, `examples/mem` measured 65.56 MiB (1×) and 83.53 MiB (2×) `PrivateMemorySize64` after rendering the common fallback symbols. The targets of 40/60 MiB were not met. The separate emoji scenario measured 88.36 MiB at 1×. `estimated_memory_bytes()` is retained for source compatibility but is not a reliable memory estimate; use the process measurement example. `warm_up()` can move common fallback loading to startup but does not reduce the required font memory.

## Changes in this phase

- `CpuPainter::measure_text`, `TextMetrics`, and `CpuPainter::warm_up()` are public API additions.
- `CpuPainter::resize(width, height, dpi)` reuses loaded fonts and icons while replacing the retained pixel surface.
- `TermGrid` merges adjacent equal-background cells into pixel-snapped row spans and batches compatible ASCII glyphs.
- The optional `TermGrid` cursor is a DPI-scaled vertical bar, not a block cursor; underline thickness is DPI-scaled too.
- Static Figtree Regular/SemiBold files are used for Regular (400) and Medium/Bold (600) when both are available. Medium and Bold are the same 600 face; 500 and 700 are unavailable.

## Example

```rust
use ade_core::{Command, CpuPainter, Damage, DisplayList, Rgba, Radii, Rect};
let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
let mut list = DisplayList { background: Rgba::rgb(18, 23, 26), ..Default::default() };
list.push(Command::Rect {
    rect: Rect::new(20.0, 20.0, 180.0, 48.0),
    color: Rgba::rgb(28, 36, 40),
    radii: Radii { tl: 10.0, tr: 10.0, br: 10.0, bl: 10.0 },
    stroke: None,
    shadow: None,
});
let mut painter = CpuPainter::new(1600, 960, 1.0, root);
painter.render(&list, &Damage::full(1600.0, 960.0));
painter.save_png("frame.png").unwrap();
```

The corresponding constructor and render example in the `CpuPainter::new` API docs is compiled as a Rust doc-test by `cargo test -p ade-core`.

Run the complete headless showcase with `cargo run -p ade-core --release --example render_png`. It emits 1600×960 and 3200×1920 (2× DPI) PNGs under `crates/ade-core/out/`, which is git-ignored.

The three 96×64 PNG fixtures are in `crates/ade-core/tests/golden/`. Tests compare the corresponding premultiplied RGBA byte sidecars with a 3/255 per-channel tolerance; no PNG decoder dependency is added. To intentionally refresh both forms, run `UPDATE_GOLDEN=1 cargo test -p ade-core --test golden` (PowerShell: `$env:UPDATE_GOLDEN='1'; cargo test -p ade-core --test golden`).
