use std::env;
use std::io::{self, Write};
use telar_cli::cli;
use telar_powers::process::ExitCode;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    if cli::try_complete() {
        return ExitCode::SUCCESS;
    }
    let args: Vec<String> = env::args().skip(1).collect();
    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();
    match cli::run(&args, &mut out, &mut err) {
        Ok(code) => code,
        Err(io_err) => {
            if writeln!(err, "error: {io_err}").is_err() {
                return ExitCode::from(1);
            }
            ExitCode::from(1)
        }
    }
}
