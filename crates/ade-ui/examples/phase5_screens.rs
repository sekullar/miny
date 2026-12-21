use std::{fs, path::Path};

use ade_core::{CpuPainter, Damage};
use ade_ui::{screens, theme::Theme};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("out");
    fs::create_dir_all(&out)?;
    let theme = Theme::dark();
    let mut measure = CpuPainter::new(64, 64, 1.0, root.clone());
    ade_ui::warm_up_painter(&mut measure);
    let screens = [
        screens::build_ministur(&mut measure, &theme),
        screens::build_ministur_synthetic(&mut measure, &theme),
        screens::build_welcome_recent(&mut measure, &theme),
        screens::build_welcome_empty(&mut measure, &theme),
        screens::build_welcome_unclean(&mut measure, &theme),
    ];
    for dpi in [1.0_f32, 2.0] {
        let suffix = if dpi == 1.0 { "1x" } else { "2x" };
        for screen in &screens {
            let width = (screen.logical_w * dpi) as u32;
            let height = (screen.logical_h * dpi) as u32;
            let mut painter = CpuPainter::new(width, height, dpi, root.clone());
            ade_ui::warm_up_painter(&mut painter);
            painter.render(
                &screen.display_list,
                &Damage::full(screen.logical_w, screen.logical_h),
            );
            let path = out.join(format!("{}_{}.png", screen.name, suffix));
            painter.save_png(&path)?;
            println!("{}", path.display());
        }
    }
    Ok(())
}
