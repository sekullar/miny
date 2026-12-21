use std::fs;
use std::path::Path;

use ade_core::{CpuPainter, Damage};
use ade_ui::screens::{build_all_screens, build_main_code_dpi};
use ade_ui::theme::Theme;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let project_root = manifest_dir.join("../..");
    let out_dir = manifest_dir.join("out");
    fs::create_dir_all(&out_dir)?;

    let theme = Theme::dark();
    let mut measurer = CpuPainter::new(64, 64, 1.0, project_root.clone());
    ade_ui::warm_up_painter(&mut measurer);
    let screens = build_all_screens(&mut measurer, &theme);

    for (dpi, suffix) in [(1.0_f32, "1x"), (2.0_f32, "2x")] {
        // Reuse one painter per surface geometry instead of re-allocating for every identical 1600x960 screen.
        let mut main_painter: Option<(u32, u32, CpuPainter)> = None;
        for screen in &screens {
            let phys_w = (screen.logical_w * dpi).round() as u32;
            let phys_h = (screen.logical_h * dpi).round() as u32;
            let reuse_main = main_painter
                .as_ref()
                .is_some_and(|(w, h, _)| *w == phys_w && *h == phys_h);
            let painter = if reuse_main {
                &mut main_painter.as_mut().unwrap().2
            } else {
                let mut p = CpuPainter::new(phys_w, phys_h, dpi, project_root.clone());
                ade_ui::warm_up_painter(&mut p);
                if (screen.logical_w - ade_ui::theme::WINDOW_W).abs() < 0.5
                    && (screen.logical_h - ade_ui::theme::WINDOW_H).abs() < 0.5
                {
                    main_painter = Some((phys_w, phys_h, p));
                    &mut main_painter.as_mut().unwrap().2
                } else {
                    p.render(
                        &screen.display_list,
                        &Damage::full(screen.logical_w, screen.logical_h),
                    );
                    let path = out_dir.join(format!("{}_{}.png", screen.name, suffix));
                    p.save_png(&path)?;
                    println!(
                        "Rendered {} ({}x{}, {:.2}x DPI) -> {}",
                        screen.name,
                        phys_w,
                        phys_h,
                        dpi,
                        path.display()
                    );
                    continue;
                }
            };
            painter.render(
                &screen.display_list,
                &Damage::full(screen.logical_w, screen.logical_h),
            );
            let path = out_dir.join(format!("{}_{}.png", screen.name, suffix));
            painter.save_png(&path)?;
            println!(
                "Rendered {} ({}x{}, {:.2}x DPI) -> {}",
                screen.name,
                phys_w,
                phys_h,
                dpi,
                path.display()
            );
        }
    }

    // Fractional DPI verification screens (1.25x and 1.5x) for the main window
    for (dpi, suffix) in [(1.25_f32, "1_25x"), (1.5_f32, "1_5x")] {
        let screen = build_main_code_dpi("01_main_code", &mut measurer, &theme, dpi);
        let phys_w = (screen.logical_w * dpi).round() as u32;
        let phys_h = (screen.logical_h * dpi).round() as u32;
        let mut p = CpuPainter::new(phys_w, phys_h, dpi, project_root.clone());
        ade_ui::warm_up_painter(&mut p);
        p.render(
            &screen.display_list,
            &Damage::full(screen.logical_w, screen.logical_h),
        );
        let path = out_dir.join(format!("{}_{}.png", screen.name, suffix));
        p.save_png(&path)?;
        println!(
            "Rendered {} ({}x{}, {:.2}x DPI) -> {}",
            screen.name,
            phys_w,
            phys_h,
            dpi,
            path.display()
        );
    }

    Ok(())
}
