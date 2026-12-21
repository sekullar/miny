use ade_core::{
    Cell, Command, CpuPainter, Cursor, Damage, DisplayList, FontFamily, Radii, Rect, Rgba,
    TextAlign, Weight,
};
use std::{path::PathBuf, time::Instant};

fn color(hex: (u8, u8, u8)) -> Rgba {
    Rgba::rgb(hex.0, hex.1, hex.2)
}
fn scene() -> DisplayList {
    let mut d = DisplayList {
        background: color((18, 23, 26)),
        ..DisplayList::default()
    };
    d.push(Command::Rect {
        rect: Rect::new(26., 26., 1548., 908.),
        color: color((21, 27, 30)),
        radii: Radii {
            tl: 16.,
            tr: 16.,
            br: 16.,
            bl: 16.,
        },
        stroke: None,
        shadow: None,
    });
    d.push(Command::Text {
        x: 56.,
        y: 78.,
        text: "Miny \u{00b7} CPU DisplayList denemesi".into(),
        color: color((207, 214, 216)),
        size: 23.,
        font: FontFamily::Ui,
        weight: Weight::Bold,
        align: TextAlign::Left,
        max_width: None,
        ellipsis: false,
    });
    // Session row and context ring.
    d.push(Command::Rect {
        rect: Rect::new(52., 112., 360., 72.),
        color: color((29, 37, 41)),
        radii: Radii {
            tl: 10.,
            tr: 10.,
            br: 10.,
            bl: 10.,
        },
        stroke: None,
        shadow: None,
    });
    d.push(Command::Ring {
        cx: 86.,
        cy: 148.,
        r: 13.,
        width: 3.,
        start: -90.,
        sweep: 360.,
        color: color((38, 48, 54)),
        round_cap: false,
    });
    d.push(Command::Ring {
        cx: 86.,
        cy: 148.,
        r: 13.,
        width: 3.,
        start: -90.,
        sweep: 232.,
        color: color((121, 189, 177)),
        round_cap: true,
    });
    d.push(Command::Icon {
        name: "claude".into(),
        x: 76.,
        y: 138.,
        size: 20.,
        override_color: None,
    });
    d.push(Command::Text {
        x: 116.,
        y: 145.,
        text: "\u{00c7}al\u{0131}\u{015f}an oturum \u{00b7} \u{011f}\u{00fc}\u{015f}i\u{00f6}\u{00e7} \u{011e}\u{00dc}\u{015e}\u{0130}\u{00d6}\u{00c7}".into(),
        color: color((190, 199, 202)),
        size: 16.,
        font: FontFamily::Ui,
        weight: Weight::Regular,
        align: TextAlign::Left,
        max_width: None,
        ellipsis: false,
    });
    d.push(Command::Text {
        x: 116.,
        y: 166.,
        text: "\u{23bf}  \u{2442}  \u{273b}  \u{25cf}  \u{23fa}  \u{00b7} font fallback".into(),
        color: color((143, 154, 159)),
        size: 14.,
        font: FontFamily::Mono,
        weight: Weight::Regular,
        align: TextAlign::Left,
        max_width: None,
        ellipsis: false,
    });
    // Floating tab.
    d.push(Command::Rect {
        rect: Rect::new(458., 118., 228., 44.),
        color: color((33, 42, 47)),
        radii: Radii {
            tl: 10.,
            tr: 10.,
            br: 10.,
            bl: 10.,
        },
        stroke: None,
        shadow: Some((0., 4., 12., Rgba(0, 0, 0, 115))),
    });
    d.push(Command::Icon {
        name: "codex".into(),
        x: 472.,
        y: 129.,
        size: 20.,
        override_color: None,
    });
    d.push(Command::Text {
        x: 501.,
        y: 145.,
        text: "U\u{00e7}an sekme \u{00b7} Codex".into(),
        color: color((210, 217, 219)),
        size: 15.,
        font: FontFamily::Ui,
        weight: Weight::Medium,
        align: TextAlign::Left,
        max_width: None,
        ellipsis: false,
    });
    // Quota strip and bars.
    d.push(Command::Rect {
        rect: Rect::new(52., 220., 1460., 102.),
        color: color((22, 28, 31)),
        radii: Radii {
            tl: 12.,
            tr: 12.,
            br: 12.,
            bl: 12.,
        },
        stroke: None,
        shadow: None,
    });
    d.push(Command::Text {
        x: 72.,
        y: 254.,
        text: "KOTA".into(),
        color: color((179, 188, 192)),
        size: 14.,
        font: FontFamily::Ui,
        weight: Weight::Bold,
        align: TextAlign::Left,
        max_width: None,
        ellipsis: false,
    });
    for (i, (name, pct, fg)) in [
        ("Claude 5 saat", 0.74, color((111, 170, 159))),
        ("Codex hafta", 0.39, color((207, 174, 114))),
        ("agy 5 saat", 0.12, color((191, 174, 132))),
    ]
    .into_iter()
    .enumerate()
    {
        let y = 244. + i as f32 * 24.;
        d.push(Command::Text {
            x: 180.,
            y: y + 11.,
            text: name.into(),
            color: color((190, 199, 202)),
            size: 13.,
            font: FontFamily::Ui,
            weight: Weight::Regular,
            align: TextAlign::Left,
            max_width: None,
            ellipsis: false,
        });
        d.push(Command::Rect {
            rect: Rect::new(322., y, 300., 6.),
            color: color((34, 43, 48)),
            radii: Radii {
                tl: 3.,
                tr: 3.,
                br: 3.,
                bl: 3.,
            },
            stroke: None,
            shadow: None,
        });
        d.push(Command::Rect {
            rect: Rect::new(322., y, 300. * pct, 6.),
            color: fg,
            radii: Radii {
                tl: 3.,
                tr: 3.,
                br: 3.,
                bl: 3.,
            },
            stroke: None,
            shadow: None,
        });
    }
    // agy gradient brand and terminal grid.
    d.push(Command::Icon {
        name: "agy".into(),
        x: 704.,
        y: 238.,
        size: 52.,
        override_color: None,
    });
    d.push(Command::Rect {
        rect: Rect::new(52., 360., 1460., 525.),
        color: color((18, 23, 26)),
        radii: Radii {
            tl: 12.,
            tr: 12.,
            br: 12.,
            bl: 12.,
        },
        stroke: None,
        shadow: None,
    });
    let plain = |ch, fg| Cell {
        ch,
        fg,
        bg: None,
        bold: false,
        italic: false,
        underline: false,
        inverse: false,
    };
    let rows = vec![
        vec![
            plain('$', color((121, 189, 177))),
            plain(' ', color((190, 199, 202))),
            plain('c', color((190, 199, 202))),
            plain('a', color((190, 199, 202))),
            plain('r', color((190, 199, 202))),
            plain('g', color((190, 199, 202))),
            plain('o', color((190, 199, 202))),
            plain(' ', color((190, 199, 202))),
            plain('t', color((190, 199, 202))),
            plain('e', color((190, 199, 202))),
            plain('s', color((190, 199, 202))),
            plain('t', color((190, 199, 202))),
        ],
        vec![
            plain('\u{2713}', color((121, 189, 177))),
            plain(' ', color((190, 199, 202))),
            plain('T', color((190, 199, 202))),
            plain('\u{00fc}', color((190, 199, 202))),
            plain('r', color((190, 199, 202))),
            plain('k', color((190, 199, 202))),
            plain('\u{00e7}', color((190, 199, 202))),
            plain('e', color((190, 199, 202))),
            plain(' ', color((190, 199, 202))),
            plain('\u{011f}', color((190, 199, 202))),
            plain('\u{00fc}', color((190, 199, 202))),
            plain('\u{015f}', color((190, 199, 202))),
            plain('i', color((190, 199, 202))),
            plain('\u{00f6}', color((190, 199, 202))),
            plain('\u{00e7}', color((190, 199, 202))),
        ],
        vec![
            plain('\u{23bf}', color((143, 154, 159))),
            plain(' ', color((190, 199, 202))),
            plain('\u{2442}', color((143, 154, 159))),
            plain(' ', color((190, 199, 202))),
            plain('\u{273b}', color((143, 154, 159))),
            plain(' ', color((190, 199, 202))),
            plain('\u{25cf}', color((143, 154, 159))),
            plain(' ', color((190, 199, 202))),
            plain('\u{23fa}', color((143, 154, 159))),
        ],
    ];
    d.push(Command::TermGrid {
        x: 78.,
        y: 403.,
        // Match the design terminal cell width so fallback glyphs are exercised at 1x and 2x.
        cell_w: 8.1,
        cell_h: 21.,
        rows,
        cursor: Some(Cursor {
            row: 2,
            col: 10,
            color: color((121, 189, 177)),
        }),
    });
    d
}
fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = root.canonicalize().expect("workspace root");
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out");
    let list = scene();
    let mut painter = CpuPainter::new(1600, 960, 1., &root);
    let full = Damage::full(1600., 960.);
    painter.render(&list, &full);
    painter
        .save_png(out.join("render-1600x960.png"))
        .expect("save 1x PNG");
    let mut two = CpuPainter::new(3200, 1920, 2., &root);
    two.render(&list, &full);
    two.save_png(out.join("render-1600x960-2x.png"))
        .expect("save 2x PNG");
    let measure = |painter: &mut CpuPainter, damage: &Damage, iterations: usize| {
        let start = Instant::now();
        for _ in 0..iterations {
            painter.render(&list, damage);
        }
        start.elapsed().as_secs_f64() * 1000. / iterations as f64
    };
    let tiny = Damage {
        rects: vec![Rect::new(700., 700., 10., 10.)],
    };
    let row = Damage {
        rects: vec![Rect::new(52., 403., 1460., 21.)],
    };
    let full_ms = measure(&mut painter, &full, 20);
    let tiny_ms = measure(&mut painter, &tiny, 100);
    let row_ms = measure(&mut painter, &row, 100);
    let tiny_2x_ms = measure(&mut two, &tiny, 100);
    let row_2x_ms = measure(&mut two, &row, 100);
    let full_2x_ms = measure(&mut two, &full, 10);
    println!(
        "PNG: {} (1600x960), {} (3200x1920, DPI 2x)",
        out.join("render-1600x960.png").display(),
        out.join("render-1600x960-2x.png").display()
    );
    println!(
        "1x avg full render: {full_ms:.3} ms; 10x10 damage: {tiny_ms:.3} ms; one terminal row: {row_ms:.3} ms"
    );
    println!(
        "2x avg full render: {full_2x_ms:.3} ms; 10x10 damage: {tiny_2x_ms:.3} ms; one terminal row: {row_2x_ms:.3} ms"
    );
}
