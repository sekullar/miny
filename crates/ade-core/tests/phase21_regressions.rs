use ade_core::{
    Command, CpuPainter, Damage, DisplayList, FontFamily, Radii, Rect, Rgba, TextAlign, Weight,
};
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn compare_icon_golden(name: &str, dpi: f32) {
    let dimension = (64. * dpi) as u32;
    let mut painter = CpuPainter::new(dimension, dimension, dpi, root());
    let mut list = DisplayList::default();
    list.push(Command::Icon {
        name: name.into(),
        x: 8.,
        y: 8.,
        size: 24.,
        override_color: None,
    });
    painter.render(&list, &Damage::full(64., 64.));
    let actual = painter.pixels().data();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("icon-{name}-{}x.rgba", dpi as u32));
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(path, actual).unwrap();
        return;
    }
    let expected =
        std::fs::read(&path).unwrap_or_else(|_| panic!("missing icon golden {}", path.display()));
    assert_eq!(actual.len(), expected.len());
    let outside = actual
        .as_chunks::<4>()
        .0
        .iter()
        .zip(expected.as_chunks::<4>().0.iter())
        .filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 1))
        .count();
    assert!(
        outside == 0,
        "{name} {dpi}x golden differs at {outside} pixels"
    );
}
fn text_list(align: TextAlign) -> DisplayList {
    let mut list = DisplayList {
        background: Rgba::rgb(18, 23, 26),
        ..Default::default()
    };
    list.push(Command::Text {
        x: 180.,
        y: 60.,
        text: "%71".into(),
        color: Rgba::rgb(240, 240, 240),
        size: 20.,
        font: FontFamily::Ui,
        weight: Weight::Regular,
        align,
        max_width: None,
        ellipsis: false,
    });
    list
}

#[test]
fn damaged_left_area_preserves_right_aligned_text() {
    let mut full = CpuPainter::new(256, 96, 1., root());
    let mut damaged = CpuPainter::new(256, 96, 1., root());
    full.render(&text_list(TextAlign::Right), &Damage::full(256., 96.));
    damaged.render(&text_list(TextAlign::Right), &Damage::full(256., 96.));
    damaged.render(
        &text_list(TextAlign::Right),
        &Damage {
            rects: vec![Rect::new(130., 0., 40., 96.)],
        },
    );
    assert_eq!(full.pixels().data(), damaged.pixels().data());
}

#[test]
fn damage_with_stroke_and_shadow_matches_full_frame_at_fractional_dpi() {
    let mut list = DisplayList {
        background: Rgba::rgb(18, 23, 26),
        ..Default::default()
    };
    list.push(Command::Rect {
        rect: Rect::new(44.2, 32.4, 48., 28.),
        color: Rgba::rgb(30, 40, 50),
        radii: Radii {
            tl: 5.,
            tr: 5.,
            br: 5.,
            bl: 5.,
        },
        stroke: Some(ade_core::StrokeStyle {
            color: Rgba::rgb(230, 230, 230),
            width: 3.,
        }),
        shadow: Some((0., 5., 8., Rgba(0, 0, 0, 100))),
    });
    for dpi in [1., 1.5, 2.] {
        let mut full = CpuPainter::new((160. * dpi) as u32, (96. * dpi) as u32, dpi, root());
        let mut partial = CpuPainter::new((160. * dpi) as u32, (96. * dpi) as u32, dpi, root());
        full.render(&list, &Damage::full(160., 96.));
        partial.render(&list, &Damage::full(160., 96.));
        partial.render(
            &list,
            &Damage {
                rects: vec![Rect::new(36.3, 26.7, 70.2, 46.1)],
            },
        );
        let mismatches = full
            .pixels()
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .zip(partial.pixels().data().as_chunks::<4>().0.iter())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| (i % (160. * dpi) as usize, i / (160. * dpi) as usize))
            .collect::<Vec<_>>();
        let vals = mismatches.first().map(|(x, y)| {
            let i = (y * (160. * dpi) as usize + x) * 4;
            (
                &full.pixels().data()[i..i + 4],
                &partial.pixels().data()[i..i + 4],
            )
        });
        assert!(
            mismatches.is_empty(),
            "dpi={dpi}, {} mismatched pixels, first={:?} values={vals:?}",
            mismatches.len(),
            &mismatches[..mismatches.len().min(8)]
        );
    }
}

#[test]
fn random_damage_regions_replay_the_same_pixels_for_aligned_text_and_effects() {
    let mut list = DisplayList {
        background: Rgba::rgb(18, 23, 26),
        ..Default::default()
    };
    list.push(Command::Text {
        x: 180.,
        y: 60.,
        text: "%71 centered".into(),
        color: Rgba::rgb(240, 240, 240),
        size: 20.,
        font: FontFamily::Ui,
        weight: Weight::Regular,
        align: TextAlign::Center,
        max_width: None,
        ellipsis: false,
    });
    list.push(Command::Rect {
        rect: Rect::new(44., 32., 48., 28.),
        color: Rgba::rgb(30, 40, 50),
        radii: Radii {
            tl: 5.,
            tr: 5.,
            br: 5.,
            bl: 5.,
        },
        stroke: Some(ade_core::StrokeStyle {
            color: Rgba::rgb(230, 230, 230),
            width: 3.,
        }),
        shadow: Some((0., 5., 8., Rgba(0, 0, 0, 100))),
    });
    for dpi in [1., 1.5, 2.] {
        let (w, h) = ((256. * dpi) as u32, (96. * dpi) as u32);
        let mut full = CpuPainter::new(w, h, dpi, root());
        let mut partial = CpuPainter::new(w, h, dpi, root());
        full.render(&list, &Damage::full(256., 96.));
        partial.render(&list, &Damage::full(256., 96.));
        let mut seed = 0x9e37_79b9u32;
        for _ in 0..48 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = (seed % 220) as f32;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let y = (seed % 70) as f32;
            let damage = Damage {
                rects: vec![Rect::new(x, y, 12.3, 9.7)],
            };
            partial.render(&list, &damage);
        }
        let differences = full
            .pixels()
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .zip(partial.pixels().data().as_chunks::<4>().0.iter())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, (a, b))| {
                (
                    i % w as usize,
                    i / w as usize,
                    a.iter()
                        .zip(b.iter())
                        .map(|(x, y)| x.abs_diff(*y))
                        .max()
                        .unwrap_or(0),
                )
            })
            .collect::<Vec<_>>();
        let max_delta = differences.iter().map(|d| d.2).max().unwrap_or(0);
        assert!(
            max_delta <= 2,
            "fractional damage differed by more than 2/255 at {dpi}x: {} pixels, max delta {max_delta}, first {:?}",
            differences.len(),
            &differences[..differences.len().min(8)]
        );
    }
}

#[test]
fn zero_sized_surface_and_invalid_commands_do_not_panic() {
    let root = root();
    let result = std::panic::catch_unwind(|| CpuPainter::new(0, 0, f32::NAN, root));
    assert!(result.is_ok());
}

#[test]
fn public_text_measurement_and_small_cell_symbols() {
    let mut painter = CpuPainter::new(256, 96, 1., root());
    let metrics = painter.measure_text("⎿ ✻ ⏺ ● ⑂", 8.1, FontFamily::Mono, Weight::Regular);
    assert!(metrics.width > 0. && metrics.height > 0.);
    let mut list = DisplayList::default();
    list.push(Command::TermGrid {
        x: 0.,
        y: 0.,
        cell_w: 8.1,
        cell_h: 13.,
        rows: vec![
            "⎿✻⏺●⑂"
                .chars()
                .map(|ch| ade_core::Cell {
                    ch,
                    fg: Rgba::rgb(255, 255, 255),
                    bg: None,
                    bold: false,
                    italic: false,
                    underline: false,
                    inverse: false,
                })
                .collect(),
        ],
        cursor: None,
    });
    painter.render(&list, &Damage::full(256., 96.));
    for i in 0..5 {
        let left = (i as f32 * 8.1).floor() as usize;
        let right = ((i as f32 + 1.) * 8.1).ceil() as usize;
        let ink = (0..13).any(|y| {
            (left..right).any(|x| {
                let at = (y * 256 + x) * 4;
                painter.pixels().data()[at..at + 3].iter().any(|v| *v > 0)
            })
        });
        assert!(ink, "missing glyph in cell {i}");
    }
}

#[test]
fn static_figtree_weight_requests_select_distinct_faces() {
    let render = |weight| {
        let mut painter = CpuPainter::new(160, 48, 1., root());
        let mut list = DisplayList::default();
        list.push(Command::Text {
            x: 8.,
            y: 32.,
            text: "Figtree 600".into(),
            color: Rgba::rgb(255, 255, 255),
            size: 24.,
            font: FontFamily::Ui,
            weight,
            align: TextAlign::Left,
            max_width: None,
            ellipsis: false,
        });
        painter.render(&list, &Damage::full(160., 48.));
        painter.pixels().data().to_vec()
    };
    assert_ne!(render(Weight::Regular), render(Weight::Medium));
}

#[test]
fn wide_gradient_reaches_the_far_edge_and_preserves_alpha() {
    let mut painter = CpuPainter::new(1600, 32, 1., root());
    let mut list = DisplayList {
        background: Rgba::rgb(8, 8, 8),
        ..Default::default()
    };
    list.push(Command::GradientRect {
        rect: Rect::new(0., 0., 1500., 20.),
        radii: Radii::default(),
        gradient: ade_core::Gradient {
            from: (0., 0.),
            to: (1., 0.),
            stops: vec![(0., Rgba(255, 0, 0, 255)), (1., Rgba(0, 0, 255, 255))],
        },
    });
    painter.render(&list, &Damage::full(1600., 32.));
    let pixel = |x: usize| &painter.pixels().data()[(10 * 1600 + x) * 4..(10 * 1600 + x) * 4 + 4];
    assert!(
        pixel(1490)[2] > pixel(1490)[0],
        "gradient did not reach its blue end: {:?}",
        pixel(1490)
    );
}

#[test]
fn invalid_numbers_and_long_text_are_bounded() {
    let mut painter = CpuPainter::new(32, 32, 1., root());
    let mut list = DisplayList::default();
    list.push(Command::Icon {
        name: "agy".into(),
        x: f32::NAN,
        y: f32::INFINITY,
        size: f32::NAN,
        override_color: None,
    });
    list.push(Command::Rect {
        rect: Rect::new(f32::NAN, -1e30, f32::INFINITY, -5.),
        color: Rgba::rgb(1, 2, 3),
        radii: Radii::default(),
        stroke: None,
        shadow: None,
    });
    list.push(Command::Text {
        x: 0.,
        y: 10.,
        text: "x".repeat(25_000),
        color: Rgba::rgb(255, 255, 255),
        size: 12.,
        font: FontFamily::Ui,
        weight: Weight::Regular,
        align: TextAlign::Left,
        max_width: Some(100.),
        ellipsis: true,
    });
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || painter.render(&list, &Damage::full(32., 32.))
        ))
        .is_ok()
    );
}

#[test]
fn svg_icons_render_at_one_and_two_times() {
    for (dpi, dimension) in [(1., 64), (2., 128)] {
        for (name, color) in [
            ("win-maximize", Rgba::rgb(250, 20, 30)),
            ("miny-logo", Rgba::rgb(121, 189, 177)),
            ("info", Rgba::rgb(220, 220, 220)),
        ] {
            let mut painter = CpuPainter::new(dimension, dimension, dpi, root());
            let mut list = DisplayList::default();
            list.push(Command::Icon {
                name: name.into(),
                x: 8.,
                y: 8.,
                size: 24.,
                override_color: Some(color),
            });
            painter.render(&list, &Damage::full(64., 64.));
            assert!(
                painter
                    .pixels()
                    .data()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|px| px[0] != 0 || px[1] != 0 || px[2] != 0),
                "{name} {dpi}x"
            );
        }
    }
}

#[test]
fn icon_shapes_render_in_both_dpi_scales_and_logo_keeps_multiple_colors() {
    for name in ["win-maximize", "miny-logo", "info", "search"] {
        compare_icon_golden(name, 1.);
        compare_icon_golden(name, 2.);
    }
    for name in ["win-maximize", "info"] {
        let mut counts = Vec::new();
        for (dpi, dimension) in [(1., 64), (2., 128)] {
            let mut painter = CpuPainter::new(dimension, dimension, dpi, root());
            let mut list = DisplayList::default();
            list.push(Command::Icon {
                name: name.into(),
                x: 8.,
                y: 8.,
                size: 24.,
                override_color: Some(Rgba::rgb(250, 20, 30)),
            });
            painter.render(&list, &Damage::full(64., 64.));
            let ink = painter
                .pixels()
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[0] > 0 || px[1] > 0 || px[2] > 0)
                .count();
            assert!(ink > 10, "{name} was not drawn at {dpi}x");
            counts.push(ink);
        }
        assert!(
            counts[1] as f32 / counts[0] as f32 > 2.0,
            "{name} stroke did not scale with DPI: {counts:?}"
        );
    }
    let mut painter = CpuPainter::new(128, 128, 1., root());
    let mut list = DisplayList::default();
    list.push(Command::Icon {
        name: "miny-logo".into(),
        x: 8.,
        y: 8.,
        size: 88.,
        override_color: None,
    });
    painter.render(&list, &Damage::full(128., 128.));
    let mint_pixels = painter
        .pixels()
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[1] > px[0] && px[1] > px[2] && px[1] > 100)
        .count();
    assert!(
        mint_pixels > 100,
        "miny-logo should retain its mint arc and dot; got {mint_pixels} mint pixels"
    );
}

#[test]
fn gradient_interpolates_stop_alpha() {
    let mut painter = CpuPainter::new(40, 12, 1., root());
    let mut list = DisplayList {
        background: Rgba::rgb(0, 0, 0),
        ..Default::default()
    };
    list.push(Command::GradientRect {
        rect: Rect::new(0., 0., 32., 8.),
        radii: Radii::default(),
        gradient: ade_core::Gradient {
            from: (0., 0.),
            to: (1., 0.),
            stops: vec![(0., Rgba(255, 255, 255, 0)), (1., Rgba(255, 255, 255, 255))],
        },
    });
    painter.render(&list, &Damage::full(40., 12.));
    let px = &painter.pixels().data()[(4 * 40 + 2) * 4..(4 * 40 + 2) * 4 + 4];
    assert!(
        px[0] < 80,
        "transparent stop should contribute little color over black, got {px:?}"
    );
}

#[test]
fn warm_up_preloads_common_fallbacks_and_empty_measurement_is_positive_zero() {
    let mut painter = CpuPainter::new(32, 32, 1., root());
    painter.warm_up();
    let metrics = painter.measure_text("", 12., FontFamily::Ui, Weight::Regular);
    assert_eq!(metrics.width.to_bits(), 0.0f32.to_bits());
    assert!(
        painter
            .measure_text("⎿ ✻ ⏺ ● ⑂ ✓", 12., FontFamily::Mono, Weight::Regular)
            .width
            > 0.
    );
}

#[test]
fn emoji_fallback_load_and_rasterization_do_not_panic() {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut painter = CpuPainter::new(64, 32, 1., root());
        let _ = painter.measure_text("😀", 16., FontFamily::Emoji, Weight::Regular);
        let mut list = DisplayList::default();
        list.push(Command::Text {
            x: 4.,
            y: 24.,
            text: "😀".into(),
            color: Rgba::rgb(255, 255, 255),
            size: 16.,
            font: FontFamily::Emoji,
            weight: Weight::Regular,
            align: TextAlign::Left,
            max_width: None,
            ellipsis: false,
        });
        painter.render(&list, &Damage::full(64., 32.));
    }));
    assert!(result.is_ok(), "emoji fallback should not panic");
}

#[test]
fn fallback_negative_cache_handles_fifty_missing_codepoints_quickly() {
    let mut painter = CpuPainter::new(32, 32, 1., root());
    let _ = painter.measure_text("\u{10ffff}", 12., FontFamily::Mono, Weight::Regular);
    let missing = (0x10ff00..0x10ff32)
        .filter_map(char::from_u32)
        .collect::<String>();
    let start = std::time::Instant::now();
    let _ = painter.measure_text(&missing, 12., FontFamily::Mono, Weight::Regular);
    assert!(
        start.elapsed() < std::time::Duration::from_millis(50),
        "50 cached missing glyphs took {:?}",
        start.elapsed()
    );
}
