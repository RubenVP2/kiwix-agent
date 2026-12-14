use std::time::Duration;

use url::Url;

pub const DEFAULT_KIWIX_URL: &str = "http://localhost:8080";

pub const USER_AGENT: &str = concat!("kiwix-agent/", env!("CARGO_PKG_VERSION"));

pub const DEFAULT_TIMEOUT_SECS: u64 = 30;

// Without a ceiling a caller can name a ZIM media entry and land the whole file in memory.
pub const MAX_BODY_BYTES: u64 = 8 * 1024 * 1024;

// One article page ≈ 2,500 tokens: enough to read from, small enough for a small context window.
pub const DEFAULT_MAX_ARTICLE_CHARS: usize = 10_000;

pub const DEFAULT_LLAMA_URL: &str = "http://localhost:8081";

pub const DEFAULT_LISTEN: &str = "0.0.0.0:9000";

pub const DEFAULT_CONTEXT_CHARS: usize = 6_000;

pub const DEFAULT_MAX_TOOL_ROUNDS: u32 = 4;

pub const DEFAULT_MAX_ANSWER_TOKENS: u32 = 512;

pub const DEFAULT_MAX_CONCURRENT: usize = 1;

pub const DEFAULT_MAX_QUEUED: usize = 4;

pub const CHAT_MAX_ARTICLE_CHARS: usize = 2_000;

pub const MAX_SESSIONS: usize = 8;

// Floor for what is left of the context budget once the system prompt, the tool schemas, and the
// answer reserve are deducted: below this, no conversation fits and every turn would be evicted as
// it arrives.
pub const MIN_TURN_CHARS: usize = 512;

// The model generates its reply inside the same context window as the prompt, so a quarter of the
// budget (at least `MIN_ANSWER_RESERVE_CHARS`) is held back before turns are sized.
pub const ANSWER_RESERVE_SHARE: usize = 4;

pub const MIN_ANSWER_RESERVE_CHARS: usize = 512;

pub fn answer_reserve_chars(context_chars: usize) -> usize {
    (context_chars / ANSWER_RESERVE_SHARE).max(MIN_ANSWER_RESERVE_CHARS)
}

// One question may claim this fraction of the context budget; the rest has to hold the answer and
// whatever the tools return.
pub const QUESTION_BUDGET_SHARE: usize = 4;

pub const MIN_QUESTION_BYTES: usize = 512;

pub const MAX_QUESTION_BYTES: usize = 8 * 1024;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_reserve_claims_a_quarter_of_the_context_budget() {
        assert_eq!(answer_reserve_chars(DEFAULT_CONTEXT_CHARS), 1_500);
        assert_eq!(answer_reserve_chars(8_000), 2_000);
    }

    #[test]
    fn answer_reserve_never_drops_below_its_floor() {
        assert_eq!(answer_reserve_chars(0), MIN_ANSWER_RESERVE_CHARS);
        assert_eq!(answer_reserve_chars(1_000), MIN_ANSWER_RESERVE_CHARS);
        assert_eq!(
            answer_reserve_chars(MIN_ANSWER_RESERVE_CHARS * ANSWER_RESERVE_SHARE),
            MIN_ANSWER_RESERVE_CHARS
        );
    }
}
