// The cache, catalogue and motion tests also run without Win32.
#[cfg(all(test, not(windows)))]
pub mod logic;

#[cfg(windows)]
#[path = "main.rs"]
mod app;

fn main() -> std::process::ExitCode {
    #[cfg(windows)]
    {
        app::run()
    }

    #[cfg(not(windows))]
    {
        eprintln!("This Win32 prototype requires Windows.");
        std::process::ExitCode::FAILURE
    }
}
