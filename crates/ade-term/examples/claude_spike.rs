//! Deney: termcore ile ETKILESIMLI bir Claude oturumu acar (oturuma ozel --settings ile statusLine),
//! kisa bir istem gonderir, cikar. Amac: statusLine stdin JSON'unun gercek halini yakalamak.
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use ade_term::{Session, SpawnOptions};

fn dump(s: &Session, tag: &str) {
    use ade_term::alacritty_terminal::grid::Dimensions;
    use ade_term::alacritty_terminal::index::{Column, Line};
    let term = s.term.lock();
    let g = term.grid();
    println!("===== {tag} ({} x {}) =====", g.columns(), g.screen_lines());
    for i in 0..g.screen_lines() {
        let mut row = String::new();
        for j in 0..g.columns() {
            let c = g[Line(i as i32)][Column(j)].c;
            row.push(if c == '\0' { ' ' } else { c });
        }
        let t = row.trim_end();
        if !t.is_empty() {
            println!("{t}");
        }
    }
}

fn main() {
    let settings = std::env::args().nth(1).expect("settings json yolu");
    let cwd = std::env::args().nth(2).expect("calisma klasoru");
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let s = Session::spawn(
        SpawnOptions {
            program: "claude".into(),
            args: vec!["--settings".into(), settings, "--strict-mcp-config".into()],
            cwd: Some(cwd.into()),
            cols: 140,
            lines: 45,
            ..SpawnOptions::default()
        },
        wake,
    )
    .expect("claude baslatilamadi");
    sleep(Duration::from_secs(12));
    dump(&s, "BASLANGIC");
    s.write(b"Sadece su kelimeyi yaz: tamam".to_vec());
    sleep(Duration::from_secs(1));
    s.write(b"\r".to_vec());
    sleep(Duration::from_secs(25));
    dump(&s, "SON");
    s.write(b"/exit".to_vec());
    sleep(Duration::from_secs(1));
    s.write(b"\r".to_vec());
    sleep(Duration::from_secs(4));
    println!("bitti");
}
