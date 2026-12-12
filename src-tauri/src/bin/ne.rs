//! Console-subsystem entry on Windows; the desktop app remains `noending`.
fn main() {
    #[cfg(windows)]
    if let Some(code) = noending_lib::terminal::run_worker_if_requested() {
        std::process::exit(code);
    }
    if let Some(code) = noending_lib::terminal::identity::run_hook_helper_if_requested() {
        std::process::exit(code);
    }
    std::process::exit(noending_lib::cli::run(std::env::args().skip(1).collect()));
}
