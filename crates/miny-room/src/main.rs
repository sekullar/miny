use std::io;
use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let key_file = match miny_room::parse_args(std::env::args().skip(1)) {
        Ok(path) => path,
        Err(msg) => {
            let _ = writeln!(io::stderr(), "{msg}");
            return ExitCode::from(2);
        }
    };
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    if let Err(err) = miny_room::serve(stdin.lock(), &mut out, &key_file) {
        let _ = writeln!(io::stderr(), "miny-room I/O error: {err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
