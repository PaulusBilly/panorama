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
