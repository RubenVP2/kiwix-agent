use std::time::Duration;

use url::Url;

pub const DEFAULT_KIWIX_URL: &str = "http://localhost:8080";

pub const USER_AGENT: &str = concat!("kiwix-mcp-server/", env!("CARGO_PKG_VERSION"));

pub const DEFAULT_TIMEOUT_SECS: u64 = 30;

// Without a ceiling a caller can name a ZIM media entry and land the whole file in memory.
pub const MAX_BODY_BYTES: u64 = 8 * 1024 * 1024;

// One article page ≈ 2,500 tokens: enough to read from, small enough for a small context window.
pub const DEFAULT_MAX_ARTICLE_CHARS: usize = 10_000;

// Must be an origin: every request is built from an absolute path, which drops any base path.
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
