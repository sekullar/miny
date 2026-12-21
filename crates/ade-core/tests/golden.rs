use ade_core::*;
use std::{fs, path::PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}
fn sample(kind: u8) -> DisplayList {
    let mut d = DisplayList {
        background: Rgba::rgb(18, 23, 26),
        ..DisplayList::default()
    };
    match kind {
        0 => d.push(Command::Rect {
            rect: Rect::new(8., 8., 76., 48.),
            color: Rgba::rgb(121, 189, 177),
            radii: Radii {
                tl: 10.,
                tr: 4.,
                br: 10.,
                bl: 4.,
            },
            stroke: None,
            shadow: None,
        }),
        1 => {
            d.push(Command::Ring {
                cx: 32.,
                cy: 32.,
                r: 18.,
                width: 4.,
                start: -90.,
                sweep: 235.,
                color: Rgba::rgb(207, 174, 114),
                round_cap: true,
            });
        }
        _ => d.push(Command::Text {
            x: 4.,
            y: 42.,
            text: "\u{011f}\u{00fc}\u{015f}i\u{00f6}\u{00e7} \u{23bf} \u{2442}".into(),
            color: Rgba::rgb(190, 199, 202),
            size: 17.,
            font: FontFamily::Ui,
            weight: Weight::Regular,
            align: TextAlign::Left,
            max_width: None,
            ellipsis: false,
        }),
    }
    d
}
fn rendered(kind: u8) -> (Vec<u8>, Vec<u8>) {
    let mut p = CpuPainter::new(96, 64, 1., root());
    p.render(&sample(kind), &Damage::full(96., 64.));
    (p.pixels().encode_png().unwrap(), p.pixels().data().to_vec())
}
fn compare(kind: u8, name: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    let (actual_png, actual_pixels) = rendered(kind);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, actual_png).unwrap();
        fs::write(path.with_extension("rgba"), actual_pixels).unwrap();
        return;
    }
    let _expected_png = fs::read(&path).unwrap_or_else(|_| {
        panic!(
            "missing reference PNG {}; run with UPDATE_GOLDEN=1",
            path.display()
        )
    });
    let expected_pixels = fs::read(path.with_extension("rgba")).unwrap();
    assert_eq!(actual_pixels.len(), expected_pixels.len());
    let pixels = actual_pixels.len() / 4;
    let diff = actual_pixels
        .chunks(4)
        .zip(expected_pixels.chunks(4))
        .filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 3))
        .count();
    assert!(
        diff as f32 / (pixels as f32) < 0.002,
        "{} pixels outside tolerance: {diff}/{pixels}",
        name
    );
}
#[test]
fn golden_rounded_rect() {
    compare(0, "rounded-rect.png")
}
#[test]
fn golden_ring() {
    compare(1, "ring.png")
}
#[test]
fn golden_turkish_and_fallback_glyphs() {
    compare(2, "text-fallback.png")
}
