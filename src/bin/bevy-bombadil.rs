use bevy_bombadil::evidence::{TraceFormat, render_trace};
use std::{ffi::OsString, io, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).take(4).collect();
    let (path, format) = match args.as_slice() {
        [command, path] if command == "trace" => (path, TraceFormat::Text),
        [command, flag, path] if command == "trace" && flag == "--json" => {
            (path, TraceFormat::Json)
        }
        [command, path, flag] if command == "trace" && flag == "--json" => {
            (path, TraceFormat::Json)
        }
        _ => {
            eprintln!("usage: bevy-bombadil trace [--json] PATH");
            return ExitCode::from(2);
        }
    };
    match render_trace(path, format, io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("trace: {e}");
            ExitCode::FAILURE
        }
    }
}
