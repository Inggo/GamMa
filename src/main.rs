mod cli;
mod gui;

use clap::Parser;

fn main() {
    // die quietly on a closed pipe (`gamma list | head`) like other CLI tools,
    // instead of Rust's default of panicking on the failed print
    // SAFETY: called first thing, before any other thread exists
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let args = cli::Cli::parse();
    match args.command {
        Some(cmd) => {
            if let Err(e) = cli::run(cmd) {
                eprintln!("error: {e:#}");
                std::process::exit(1);
            }
        }
        None => {
            if let Err(e) = gui::run(args.select, args.demo_busy, args.open) {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    }
}
