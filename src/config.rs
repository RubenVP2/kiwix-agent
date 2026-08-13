use std::time::Duration;

use url::Url;

pub const DEFAULT_KIWIX_URL: &str = "http://localhost:8080";

pub const USER_AGENT: &str = concat!("kiwix-agent/", env!("CARGO_PKG_VERSION"));

pub const DEFAULT_TIMEOUT_SECS: u64 = 30;

// A ZIM stores media next to articles, so an uncapped read lands a whole video in memory.
pub const MAX_BODY_BYTES: u64 = 8 * 1024 * 1024;

pub const DEFAULT_MAX_ARTICLE_CHARS: usize = 10_000;

pub const DEFAULT_LLAMA_URL: &str = "http://localhost:8081";

pub const DEFAULT_LISTEN: &str = "0.0.0.0:9000";

pub const DEFAULT_CONTEXT_CHARS: usize = 6_000;

pub const DEFAULT_MAX_TOOL_ROUNDS: u32 = 4;

pub const DEFAULT_MAX_CONCURRENT: usize = 1;

pub const DEFAULT_MAX_QUEUED: usize = 4;

pub const CHAT_MAX_ARTICLE_CHARS: usize = 2_000;

pub const MAX_SESSIONS: usize = 8;

// `base_url` must be an origin: every request is built from an absolute path, which drops a base path.
#[derive(Debug, Clone)]
pub struct Config {
    pub base_url: Url,
    pub timeout: Duration,
    pub max_article_chars: usize,
}

impl Config {
    pub fn new(base_url: Url) -> Self {
        Self {
            base_url,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            max_article_chars: DEFAULT_MAX_ARTICLE_CHARS,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_max_article_chars(mut self, max_article_chars: usize) -> Self {
        self.max_article_chars = max_article_chars;
        self
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::new(
            DEFAULT_KIWIX_URL
                .parse()
                .expect("DEFAULT_KIWIX_URL is a valid URL"),
        )
    }
}
