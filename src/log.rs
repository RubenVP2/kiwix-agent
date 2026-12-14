use std::fmt::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

static DEBUG: AtomicBool = AtomicBool::new(false);

// stdout carries the JSON-RPC stream, so every line below goes to stderr.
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

// Greppable logfmt-style line builder so chat/tool metrics stay single-line and parseable
// without pulling in a tracing subscriber.
pub struct Fields {
    buf: String,
}

impl Fields {
    pub fn new(event: &str) -> Self {
        Self {
            buf: event.to_string(),
        }
    }

    pub fn field(&mut self, key: &str, value: impl fmt::Display) -> &mut Self {
        append_field(&mut self.buf, key, &value);
        self
    }

    pub fn opt(&mut self, key: &str, value: Option<impl fmt::Display>) -> &mut Self {
        if let Some(value) = value {
            append_field(&mut self.buf, key, &value);
        }
        self
    }

    pub fn opt_f64_1(&mut self, key: &str, value: Option<f64>) -> &mut Self {
        if let Some(value) = value.filter(|v| v.is_finite()) {
            let _ = write!(self.buf, " {key}={value:.1}");
        }
        self
    }

    pub fn into_string(self) -> String {
        self.buf
    }
}

impl fmt::Display for Fields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.buf)
    }
}

pub fn format_kv(event: &str, pairs: &[(&str, &dyn fmt::Display)]) -> String {
    let mut line = Fields::new(event);
    for (key, value) in pairs {
        append_field(&mut line.buf, key, *value);
    }
    line.into_string()
}

fn append_field(buf: &mut String, key: &str, value: &dyn fmt::Display) {
    let rendered = value.to_string();
    let needs_quotes = rendered.is_empty()
        || rendered
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '"' || ch == '=');
    if needs_quotes {
        let _ = write!(buf, " {key}={rendered:?}");
    } else {
        let _ = write!(buf, " {key}={rendered}");
    }
}

#[macro_export]
macro_rules! log_debug {
    ($event:literal; $($key:ident = $val:expr),+ $(,)?) => {
        if $crate::log::debug_enabled() {
            eprintln!(
                "DEBUG {}",
                $crate::log::format_kv(
                    $event,
                    &[$((stringify!($key), &$val as &dyn ::std::fmt::Display)),+]
                )
            );
        }
    };
    ($($arg:tt)*) => {
        if $crate::log::debug_enabled() {
            eprintln!("DEBUG {}", format_args!($($arg)*));
        }
    };
}

#[macro_export]
macro_rules! log_info {
    ($event:literal; $($key:ident = $val:expr),+ $(,)?) => {
        eprintln!(
            "INFO  {}",
            $crate::log::format_kv(
                $event,
                &[$((stringify!($key), &$val as &dyn ::std::fmt::Display)),+]
            )
        )
    };
    ($($arg:tt)*) => { eprintln!("INFO  {}", format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! log_warn {
    ($event:literal; $($key:ident = $val:expr),+ $(,)?) => {
        eprintln!(
            "WARN  {}",
            $crate::log::format_kv(
                $event,
                &[$((stringify!($key), &$val as &dyn ::std::fmt::Display)),+]
            )
        )
    };
    ($($arg:tt)*) => { eprintln!("WARN  {}", format_args!($($arg)*)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_formats_greppable_key_value_pairs_and_skips_missing_values() {
        let mut line = Fields::new("chat");
        line.field("request", 7)
            .field("round", 1)
            .field("llama_ms", 2310)
            .opt("prompt_tokens", Some(812))
            .opt("completion_tokens", Some(96))
            .opt_f64_1("tok_s", Some(41.52))
            .opt("finish", Some("stop"))
            .opt("absent", None::<u64>);

        assert_eq!(
            line.into_string(),
            "chat request=7 round=1 llama_ms=2310 prompt_tokens=812 completion_tokens=96 tok_s=41.5 finish=stop"
        );
    }

    #[test]
    fn format_kv_quotes_values_with_whitespace_or_control_characters() {
        let formatted = format_kv(
            "llama",
            &[
                ("error", &"expected value\nline 2"),
                ("empty", &""),
                ("plain", &"stop"),
            ],
        );

        assert_eq!(
            formatted,
            r#"llama error="expected value\nline 2" empty="" plain=stop"#
        );
    }

    #[test]
    fn opt_f64_1_omits_non_finite_values() {
        let mut line = Fields::new("chat");
        line.opt_f64_1("nan", Some(f64::NAN))
            .opt_f64_1("inf", Some(f64::INFINITY));

        assert_eq!(line.into_string(), "chat");
    }
}
