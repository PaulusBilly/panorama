//! Sends one made-up failure (plus a local panic and timing in loopback mode) through the app's own error reporting, and says
//! whether they were accepted. Never prints the address.
//!
//! `PANORAMA_SENTRY_DSN` names the project. Without it, or with `--local`, the reports go to a
//! listener in this process and are printed as they would arrive:
//!
//!     cargo run -p panorama-app --example error_report_check -- --local
//!
//! See ERROR-REPORTING.md for sending to a test project.
use panorama_app::error_reporting::Reporting;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    process::ExitCode,
    time::Duration,
};

fn main() -> ExitCode {
    let local = std::env::args().any(|arg| arg == "--local");
    let dsn = match std::env::var("PANORAMA_SENTRY_DSN") {
        Ok(dsn) if !local && !dsn.trim().is_empty() => dsn,
        _ => {
            println!("Sending to a listener in this process.\n");
            listen()
        }
    };
    let runtime = panorama_app::services::runtime().expect("a runtime");
    let handle = runtime.handle().clone();
    let Some((ids, delivery)) = Reporting::check(&dsn, handle, Duration::from_secs(30)) else {
        eprintln!("PANORAMA_SENTRY_DSN isn't a usable address.");
        return ExitCode::FAILURE;
    };
    println!("Failure  {}", ids[0]);
    let expected = if let Some(panic) = ids.get(1) {
        println!("Panic    {panic}");
        3
    } else {
        1
    };
    println!(
        "{} of {expected} accepted, {} not.",
        delivery.accepted, delivery.failed
    );
    if delivery.settled && delivery.accepted == expected {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn listen() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
    let port = listener.local_addr().expect("an address").port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) < 3 {
                        break;
                    }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                if reader.read_exact(&mut body).is_ok() {
                    println!("{}\n", String::from_utf8_lossy(&body).trim_end());
                }
                let _ = reader.get_mut().write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                );
            });
        }
    });
    format!("http://public@127.0.0.1:{port}/1")
}
