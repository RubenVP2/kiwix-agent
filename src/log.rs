use std::sync::atomic::{AtomicBool, Ordering};

static DEBUG: AtomicBool = AtomicBool::new(false);

// stdout carries the JSON-RPC stream, so every macro below writes to stderr.
pub fn init_from_env() {
    let on = std::env::var("RUST_LOG")
        .map(|value| {
            let value = value.to_ascii_lowercase();
            value.contains("debug") || value.contains("trace")
        })
        .unwrap_or(false);
    DEBUG.store(on, Ordering::Relaxed);
}

pub fn debug_enabled() -> bool {
    DEBUG.load(Ordering::Relaxed)
}

#[macro_export]
macro_rules! log_debug {
    ($($arg:tt)*) => {
        if $crate::log::debug_enabled() {
            eprintln!("DEBUG {}", format_args!($($arg)*));
        }
    };
}

#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => { eprintln!("INFO  {}", format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => { eprintln!("WARN  {}", format_args!($($arg)*)) };
}
