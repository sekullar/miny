//! `Miny.exe --design-demo`: a standalone preview window that draws the sample screens with the
//! real renderer and theme palettes. It starts no sessions and never touches `state.json`.
//!
//! Keys: `1`-`6` pick a color theme, `Tab` switches Code / Ministür, `Esc` closes the window.

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;

use ade_core::{CpuPainter, Damage};
use ade_ui::screens::{build_main_code_dpi, build_ministur};
use ade_ui::theme::{ColorTheme, Theme};
use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

const W: u32 = 1600;
const H: u32 = 960;

struct Demo {
    window: Option<Rc<Window>>,
    surface: Option<Surface<Rc<Window>, Rc<Window>>>,
    painter: CpuPainter,
    theme: ColorTheme,
    ministur: bool,
}

impl Demo {
    fn title(&self) -> String {
        format!(
            "Miny tasarım demosu · {} · {} (1-6 tema, Tab görünüm, Esc kapat)",
            self.theme.label(),
            if self.ministur { "Ministür" } else { "Code" }
        )
    }

    fn redraw(&mut self) {
        let theme = Theme::for_color_theme(self.theme);
        let screen = if self.ministur {
            build_ministur(&mut self.painter, &theme)
        } else {
            build_main_code_dpi("demo", &mut self.painter, &theme, 1.0)
        };
        self.painter
            .render(&screen.display_list, &Damage::full(screen.logical_w, screen.logical_h));
        if let Some(window) = &self.window {
            window.set_title(&self.title());
        }
        let Some(surface) = &mut self.surface else {
            return;
        };
        let (Some(w), Some(h)) = (NonZeroU32::new(W), NonZeroU32::new(H)) else {
            return;
        };
        if surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buf) = surface.buffer_mut() else {
            return;
        };
        let (pixels, _) = self.painter.pixels().data().as_chunks::<4>();
        for (dst, px) in buf.iter_mut().zip(pixels) {
            *dst = (u32::from(px[0]) << 16) | (u32::from(px[1]) << 8) | u32::from(px[2]);
        }
        let _ = buf.present();
    }
}

impl ApplicationHandler for Demo {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(self.title())
            .with_inner_size(PhysicalSize::new(W, H))
            .with_resizable(false);
        let Ok(window) = el.create_window(attrs) else {
            el.exit();
            return;
        };
        let window = Rc::new(window);
        if let Ok(ctx) = Context::new(window.clone())
            && let Ok(surface) = Surface::new(&ctx, window.clone())
        {
            self.surface = Some(surface);
        }
        window.request_redraw();
        self.window = Some(window);
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                match event.logical_key {
                    Key::Named(NamedKey::Escape) => el.exit(),
                    Key::Named(NamedKey::Tab) => self.ministur = !self.ministur,
                    Key::Character(ref c) => {
                        if let Some(i) = c.chars().next().and_then(|ch| ch.to_digit(10))
                            && let Some(t) = ColorTheme::ALL.get((i as usize).wrapping_sub(1))
                        {
                            self.theme = *t;
                        }
                    }
                    _ => {}
                }
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            _ => {}
        }
    }
}

pub fn run(start_theme: ColorTheme) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut painter = CpuPainter::new(W, H, 1.0, root);
    ade_ui::warm_up_painter(&mut painter);
    let mut demo = Demo {
        window: None,
        surface: None,
        painter,
        theme: start_theme,
        ministur: false,
    };
    let Ok(el) = EventLoop::new() else {
        eprintln!("design demo: event loop could not start");
        return;
    };
    let _ = el.run_app(&mut demo);
}
