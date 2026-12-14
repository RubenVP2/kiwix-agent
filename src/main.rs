use std::net::SocketAddr;
use std::time::Duration;

use rmcp::{ServiceExt, transport::stdio};
use url::Url;

#[cfg(feature = "chat")]
use kiwix_agent::chat::{Chat, LlamaOptions};
use kiwix_agent::config::{
    CHAT_MAX_ARTICLE_CHARS, DEFAULT_CONTEXT_CHARS, DEFAULT_KIWIX_URL, DEFAULT_LISTEN,
    DEFAULT_LLAMA_URL, DEFAULT_MAX_ANSWER_TOKENS, DEFAULT_MAX_ARTICLE_CHARS,
    DEFAULT_MAX_CONCURRENT, DEFAULT_MAX_QUEUED, DEFAULT_MAX_TOOL_ROUNDS, DEFAULT_TIMEOUT_SECS,
};
#[cfg(feature = "chat")]
use kiwix_agent::web::WebConfig;
use kiwix_agent::{Config, KiwixServer, log_info};

// Debug only under test: the release binary has no use for the formatting code.
#[cfg_attr(test, derive(Debug))]
struct Options {
    kiwix_url: Url,
    timeout: Duration,
    max_article_chars: usize,
}

#[cfg_attr(not(feature = "chat"), allow(dead_code))]
struct ChatOptions {
    kiwix: Options,
    llama_url: Url,
    listen: SocketAddr,
    context_chars: usize,
    max_tool_rounds: u32,
    max_answer_tokens: u32,
    temperature: Option<f64>,
    seed: Option<u64>,
    llama_api_key: Option<String>,
    max_concurrent: usize,
    max_queued: usize,
}

#[cfg(test)]
impl std::fmt::Debug for ChatOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatOptions")
            .field("kiwix", &self.kiwix)
            .field("llama_url", &self.llama_url)
            .field("listen", &self.listen)
            .field("context_chars", &self.context_chars)
            .field("max_tool_rounds", &self.max_tool_rounds)
            .field("max_answer_tokens", &self.max_answer_tokens)
            .field("temperature", &self.temperature)
            .field("seed", &self.seed)
            .field(
                "llama_api_key",
                &self.llama_api_key.as_ref().map(|_| "[redacted]"),
            )
            .field("max_concurrent", &self.max_concurrent)
            .field("max_queued", &self.max_queued)
            .finish()
    }
}

#[cfg_attr(test, derive(Debug))]
enum Action {
    Mcp(Options),
    Chat(Box<ChatOptions>),
    Help,
    Version,
}

fn help() -> String {
    let tagline = if cfg!(feature = "chat") {
        "Offline ZIM content served by kiwix-serve, for an MCP client or a browser."
    } else {
        "An MCP stdio server over kiwix-serve, serving offline ZIM content to an MCP client."
    };
    let max_article_chars_note = if cfg!(feature = "chat") {
        format!(", {CHAT_MAX_ARTICLE_CHARS} in chat mode")
    } else {
        String::new()
    };
    let chat_command = if cfg!(feature = "chat") {
        "\x20 chat                       Serve a browser chat page backed by llama-server\n"
    } else {
        ""
    };
    let chat_options = if cfg!(feature = "chat") {
        format!(
            "\nChat mode options:\n\
             \x20 --llama-url <URL>          Base URL of llama-server [env: LLAMA_URL] [default: {DEFAULT_LLAMA_URL}]\n\
             \x20 --llama-api-key <KEY>      Bearer token sent to llama-server [env: KIWIX_LLAMA_API_KEY]\n\
             \x20 --listen <ADDR>            Address to serve the page on [env: KIWIX_LISTEN] [default: {DEFAULT_LISTEN}]\n\
             \x20 --context-chars <N>        Characters sent to llama-server, system prompt and tool schemas included [env: KIWIX_CONTEXT_CHARS] [default: {DEFAULT_CONTEXT_CHARS}]\n\
             \x20 --max-tool-rounds <N>      Tool calls per question [env: KIWIX_MAX_TOOL_ROUNDS] [default: {DEFAULT_MAX_TOOL_ROUNDS}]\n\
             \x20 --max-answer-tokens <N>    Tokens llama-server may generate per reply, at least 1 [env: KIWIX_MAX_ANSWER_TOKENS] [default: {DEFAULT_MAX_ANSWER_TOKENS}]\n\
             \x20 --temperature <F>          Sampling temperature, 0.0..=2.0 [env: KIWIX_TEMPERATURE]\n\
             \x20 --seed <N>                 Sampling seed [env: KIWIX_SEED]\n\
             \x20 --max-concurrent <N>       Answers generated at once [env: KIWIX_MAX_CONCURRENT] [default: {DEFAULT_MAX_CONCURRENT}]\n\
             \x20 --max-queued <N>           Questions waiting for a slot [env: KIWIX_MAX_QUEUED] [default: {DEFAULT_MAX_QUEUED}]\n"
        )
    } else {
        String::new()
    };

    format!(
        "{tagline}\n\n\
         Usage: kiwix-agent <COMMAND> [OPTIONS]\n\n\
         Commands:\n\
         \x20 mcp                        Serve the tools over JSON-RPC on stdio\n\
         {chat_command}\n\
         Options:\n\
         \x20 --kiwix-url <URL>          Base URL of kiwix-serve [env: KIWIX_URL] [default: {DEFAULT_KIWIX_URL}]\n\
         \x20 --timeout-secs <SECS>      Request timeout, at least 1 [env: KIWIX_TIMEOUT_SECS] [default: {DEFAULT_TIMEOUT_SECS}]\n\
         \x20 --max-article-chars <N>    Longest article page get_article returns, at least 1 [env: KIWIX_MAX_ARTICLE_CHARS] [default: {DEFAULT_MAX_ARTICLE_CHARS}{max_article_chars_note}]\n\
         \x20 -h, --help                 Print help\n\
         \x20 -V, --version              Print version\n\
         {chat_options}"
    )
}

fn positive<T>(flag: &str, raw: Option<&str>, default: T) -> Result<T, String>
where
    T: std::str::FromStr + PartialOrd + From<u8>,
    T::Err: std::fmt::Display,
{
    let Some(raw) = raw else {
        return Ok(default);
    };

    match raw.trim().parse::<T>() {
        Ok(value) if value >= T::from(1u8) => Ok(value),
        Ok(_) => Err(format!("`{flag}` must be at least 1")),
        Err(err) => Err(format!("`{flag}` is not a number: {err}")),
    }
}

fn listen_addr(raw: &str) -> Result<SocketAddr, String> {
    raw.trim()
        .parse()
        .map_err(|err| format!("`--listen` is not a host:port address: {err}"))
}

// A flag wins over its environment variable, which in turn wins over the default.
fn parse<F>(argv: &[String], env: F) -> Result<Action, String>
where
    F: Fn(&str) -> Option<String>,
{
    let chat = match argv.first().map(String::as_str) {
        None | Some("-h" | "--help") => return Ok(Action::Help),
        Some("-V" | "--version") => return Ok(Action::Version),
        Some("mcp") => false,
        Some("chat") if !cfg!(feature = "chat") => {
            return Err(
                "this build has no chat mode; rebuild with `cargo build --release --features chat`"
                    .to_string(),
            );
        }
        Some("chat") => true,
        Some(other) => return Err(format!("unexpected argument `{other}`; try --help")),
    };
    let rest = &argv[1..];

    let mut url_arg = None;
    let mut timeout_arg = None;
    let mut article_chars_arg = None;
    let mut llama_arg = None;
    let mut llama_api_key_arg = None;
    let mut listen_arg = None;
    let mut context_arg = None;
    let mut rounds_arg = None;
    let mut answer_tokens_arg = None;
    let mut temperature_arg = None;
    let mut seed_arg = None;
    let mut concurrent_arg = None;
    let mut queued_arg = None;
    let mut index = 0;

    while index < rest.len() {
        let arg = rest[index].as_str();
        index += 1;

        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (arg, None),
        };

        let slot = match flag {
            "-h" | "--help" => return Ok(Action::Help),
            "-V" | "--version" => return Ok(Action::Version),
            "--kiwix-url" => &mut url_arg,
            "--timeout-secs" => &mut timeout_arg,
            "--max-article-chars" => &mut article_chars_arg,
            "--llama-url" if chat => &mut llama_arg,
            "--llama-api-key" if chat => &mut llama_api_key_arg,
            "--listen" if chat => &mut listen_arg,
            "--context-chars" if chat => &mut context_arg,
            "--max-tool-rounds" if chat => &mut rounds_arg,
            "--max-answer-tokens" if chat => &mut answer_tokens_arg,
            "--temperature" if chat => &mut temperature_arg,
            "--seed" if chat => &mut seed_arg,
            "--max-concurrent" if chat => &mut concurrent_arg,
            "--max-queued" if chat => &mut queued_arg,
            other => return Err(format!("unexpected argument `{other}`; try --help")),
        };

        *slot = Some(match inline {
            Some(value) => value.to_string(),
            None => {
                let value = rest
                    .get(index)
                    .ok_or_else(|| format!("`{flag}` needs a value"))?;
                index += 1;
                value.clone()
            }
        });
    }

    let raw_url = url_arg
        .or_else(|| env("KIWIX_URL"))
        .unwrap_or_else(|| DEFAULT_KIWIX_URL.to_string());
    let raw_timeout = timeout_arg.or_else(|| env("KIWIX_TIMEOUT_SECS"));
    let raw_article_chars = article_chars_arg.or_else(|| env("KIWIX_MAX_ARTICLE_CHARS"));

    let default_article_chars = if chat {
        CHAT_MAX_ARTICLE_CHARS
    } else {
        DEFAULT_MAX_ARTICLE_CHARS
    };

    let kiwix = Options {
        kiwix_url: http_url("--kiwix-url", &raw_url, DEFAULT_KIWIX_URL)?,
        timeout: Duration::from_secs(timeout_secs(raw_timeout.as_deref())?),
        max_article_chars: positive(
            "--max-article-chars",
            raw_article_chars.as_deref(),
            default_article_chars,
        )?,
    };

    if !chat {
        return Ok(Action::Mcp(kiwix));
    }

    let raw_llama = llama_arg
        .or_else(|| env("LLAMA_URL"))
        .unwrap_or_else(|| DEFAULT_LLAMA_URL.to_string());
    let raw_listen = listen_arg
        .or_else(|| env("KIWIX_LISTEN"))
        .unwrap_or_else(|| DEFAULT_LISTEN.to_string());

    let raw_temperature =
        temperature_arg.or_else(|| env("KIWIX_TEMPERATURE").filter(|v| !v.trim().is_empty()));
    let raw_seed = seed_arg.or_else(|| env("KIWIX_SEED").filter(|v| !v.trim().is_empty()));

    Ok(Action::Chat(Box::new(ChatOptions {
        kiwix,
        llama_url: http_url("--llama-url", &raw_llama, DEFAULT_LLAMA_URL)?,
        listen: listen_addr(&raw_listen)?,
        context_chars: positive(
            "--context-chars",
            context_arg
                .or_else(|| env("KIWIX_CONTEXT_CHARS"))
                .as_deref(),
            DEFAULT_CONTEXT_CHARS,
        )?,
        max_tool_rounds: positive(
            "--max-tool-rounds",
            rounds_arg
                .or_else(|| env("KIWIX_MAX_TOOL_ROUNDS"))
                .as_deref(),
            DEFAULT_MAX_TOOL_ROUNDS,
        )?,
        max_answer_tokens: positive(
            "--max-answer-tokens",
            answer_tokens_arg
                .or_else(|| env("KIWIX_MAX_ANSWER_TOKENS"))
                .as_deref(),
            DEFAULT_MAX_ANSWER_TOKENS,
        )?,
        temperature: temperature(raw_temperature.as_deref())?,
        seed: optional_u64("--seed", raw_seed.as_deref())?,
        llama_api_key: api_key(llama_api_key_arg, env("KIWIX_LLAMA_API_KEY"))?,
        max_concurrent: positive(
            "--max-concurrent",
            concurrent_arg
                .or_else(|| env("KIWIX_MAX_CONCURRENT"))
                .as_deref(),
            DEFAULT_MAX_CONCURRENT,
        )?,
        max_queued: positive(
            "--max-queued",
            queued_arg.or_else(|| env("KIWIX_MAX_QUEUED")).as_deref(),
            DEFAULT_MAX_QUEUED,
        )?,
    })))
}

fn temperature(raw: Option<&str>) -> Result<Option<f64>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };

    match raw.trim().parse::<f64>() {
        Ok(value) if value.is_finite() && (0.0..=2.0).contains(&value) => Ok(Some(value)),
        Ok(_) => Err("`--temperature` must be between 0.0 and 2.0".to_string()),
        Err(err) => Err(format!("`--temperature` is not a number: {err}")),
    }
}

fn optional_u64(flag: &str, raw: Option<&str>) -> Result<Option<u64>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };

    raw.trim()
        .parse::<u64>()
        .map(Some)
        .map_err(|err| format!("`{flag}` is not a non-negative integer: {err}"))
}

fn api_key(flag: Option<String>, env: Option<String>) -> Result<Option<String>, String> {
    if let Some(key) = flag {
        if key.is_empty() {
            return Err("`--llama-api-key` must not be empty".to_string());
        }
        return Ok(Some(key));
    }
    Ok(env.filter(|key| !key.is_empty()))
}

fn http_url(flag: &str, raw: &str, example: &str) -> Result<Url, String> {
    let url: Url = raw
        .parse()
        .map_err(|err: url::ParseError| format!("`{flag}`: `{raw}` is not a valid URL: {err}"))?;

    // This build carries no TLS, so an https base URL would fail on every request rather than here.
    if url.scheme() != "http" {
        return Err(format!(
            "`{flag}`: `{}` is not a supported scheme, it must be an http:// URL, e.g. {example}",
            url.scheme()
        ));
    }

    Ok(url)
}

fn timeout_secs(raw: Option<&str>) -> Result<u64, String> {
    let Some(raw) = raw else {
        return Ok(DEFAULT_TIMEOUT_SECS);
    };

    // reqwest reads zero as an already-expired deadline, which then looks like a dead server.
    match raw.trim().parse::<u64>() {
        Ok(secs) if secs >= 1 => Ok(secs),
        Ok(_) => Err("`--timeout-secs` must be at least 1".to_string()),
        Err(err) => Err(format!("`--timeout-secs` is not a number: {err}")),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();

    let options = match parse(&argv, |name| std::env::var(name).ok()) {
        Ok(Action::Mcp(options)) => options,
        #[cfg(feature = "chat")]
        Ok(Action::Chat(options)) => {
            kiwix_agent::log::init_from_env();

            let config = Config::new(options.kiwix.kiwix_url.clone())
                .with_timeout(options.kiwix.timeout)
                .with_max_article_chars(options.kiwix.max_article_chars);

            if let Err(err) = chat(&config, &options).await {
                eprintln!("error: {err}");
                std::process::exit(1);
            }
            return;
        }
        #[cfg(not(feature = "chat"))]
        Ok(Action::Chat(_options)) => {
            eprintln!(
                "error: this build has no chat mode; rebuild with `cargo build --release --features chat`"
            );
            std::process::exit(2);
        }
        Ok(Action::Help) => return print!("{}", help()),
        Ok(Action::Version) => return println!("kiwix-agent {}", env!("CARGO_PKG_VERSION")),
        Err(message) => {
            eprintln!("error: {message}");
            std::process::exit(2);
        }
    };

    kiwix_agent::log::init_from_env();

    let config = Config::new(options.kiwix_url)
        .with_timeout(options.timeout)
        .with_max_article_chars(options.max_article_chars);
    log_info!("kiwix-agent mcp on stdio, reading from {}", config.base_url);

    if let Err(err) = serve(&config).await {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

async fn serve(config: &Config) -> Result<(), Box<dyn std::error::Error>> {
    KiwixServer::new(config)?
        .serve(stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}

#[cfg(feature = "chat")]
async fn chat(config: &Config, options: &ChatOptions) -> Result<(), Box<dyn std::error::Error>> {
    let llama = LlamaOptions {
        max_tokens: Some(options.max_answer_tokens),
        temperature: options.temperature,
        seed: options.seed,
        api_key: options.llama_api_key.clone(),
    };
    let chat = Chat::new(config, &options.llama_url, options.max_tool_rounds, llama)?;
    let web = WebConfig {
        listen: options.listen,
        max_concurrent: options.max_concurrent,
        max_queued: options.max_queued,
        context_chars: options.context_chars,
    };

    log_info!(
        "reading from {}, asking {}",
        config.base_url,
        options.llama_url
    );
    kiwix_agent::web::serve(web, chat).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Options, String> {
        let mut argv: Vec<String> = vec!["mcp".to_string()];
        argv.extend(args.iter().map(|arg| arg.to_string()));
        match parse(&argv, |_| None)? {
            Action::Mcp(options) => Ok(options),
            _ => Err("not an mcp run".to_string()),
        }
    }

    #[test]
    fn accepts_an_http_base_url() {
        assert_eq!(
            run(&["--kiwix-url", "http://kiwix.example.org"])
                .unwrap()
                .kiwix_url
                .as_str(),
            "http://kiwix.example.org/"
        );
    }

    #[test]
    fn accepts_a_flag_joined_with_an_equals_sign() {
        let options = run(&["--kiwix-url=http://nas.local:80", "--timeout-secs=5"]).unwrap();

        assert_eq!(options.kiwix_url.as_str(), "http://nas.local/");
        assert_eq!(options.timeout, Duration::from_secs(5));
    }

    #[test]
    fn falls_back_to_the_environment_then_the_default() {
        let argv = vec!["mcp".to_string()];
        let from_env = match parse(&argv, |name| {
            (name == "KIWIX_URL").then(|| "http://from-env:9000".to_string())
        })
        .unwrap()
        {
            Action::Mcp(options) => options,
            _ => panic!("expected an mcp run"),
        };

        assert_eq!(from_env.kiwix_url.as_str(), "http://from-env:9000/");
        assert_eq!(
            run(&[]).unwrap().kiwix_url.as_str(),
            "http://localhost:8080/"
        );
    }

    #[test]
    fn reads_the_timeout_and_article_cap_from_the_environment() {
        let argv = vec!["mcp".to_string()];
        let options = match parse(&argv, |name| match name {
            "KIWIX_TIMEOUT_SECS" => Some("7".to_string()),
            "KIWIX_MAX_ARTICLE_CHARS" => Some("1234".to_string()),
            _ => None,
        })
        .unwrap()
        {
            Action::Mcp(options) => options,
            _ => panic!("expected an mcp run"),
        };

        assert_eq!(options.timeout, Duration::from_secs(7));
        assert_eq!(options.max_article_chars, 1234);
    }

    #[test]
    fn prefers_the_flag_over_the_environment() {
        let argv = vec![
            "mcp".to_string(),
            "--kiwix-url".to_string(),
            "http://flag:1".to_string(),
        ];
        let options = match parse(&argv, |name| {
            (name == "KIWIX_URL").then(|| "http://env:2".to_string())
        })
        .unwrap()
        {
            Action::Mcp(options) => options,
            _ => panic!("expected an mcp run"),
        };

        assert_eq!(options.kiwix_url.as_str(), "http://flag:1/");
    }

    #[test]
    fn rejects_a_base_url_that_is_not_http() {
        // A cannot-be-a-base URL would otherwise reach `path_segments_mut` once per article.
        let err = run(&["--kiwix-url", "mailto:a@b.com"]).unwrap_err();

        assert!(err.contains("must be an http:// URL"), "{err}");
    }

    #[test]
    fn rejects_an_https_base_url_because_this_build_has_no_tls() {
        let err = run(&["--kiwix-url", "https://kiwix.example.org"]).unwrap_err();

        assert!(err.contains("must be an http:// URL"), "{err}");
    }

    #[test]
    fn accepts_a_max_article_chars_flag() {
        let options = run(&["--max-article-chars", "5000"]).unwrap();

        assert_eq!(options.max_article_chars, 5000);
    }

    #[test]
    fn defaults_the_article_cap_and_rejects_zero() {
        use kiwix_agent::config::DEFAULT_MAX_ARTICLE_CHARS;

        assert_eq!(
            run(&[]).unwrap().max_article_chars,
            DEFAULT_MAX_ARTICLE_CHARS
        );
        assert!(
            run(&["--max-article-chars", "0"])
                .unwrap_err()
                .contains("max-article-chars")
        );
    }

    #[test]
    fn rejects_a_zero_timeout() {
        let err = run(&["--timeout-secs", "0"]).unwrap_err();

        assert!(err.contains("timeout-secs"), "{err}");
    }

    #[test]
    fn rejects_a_timeout_that_is_not_a_number() {
        assert!(
            run(&["--timeout-secs", "soon"])
                .unwrap_err()
                .contains("timeout-secs")
        );
    }

    #[test]
    fn rejects_a_bare_host_and_port() {
        // `localhost:8080` parses as a URL whose scheme is `localhost`, the typo this guard catches.
        assert!(run(&["--kiwix-url", "localhost:8080"]).is_err());
    }

    #[test]
    fn rejects_a_flag_with_no_value_and_an_unknown_flag() {
        assert!(run(&["--kiwix-url"]).unwrap_err().contains("needs a value"));
        assert!(run(&["--colour"]).unwrap_err().contains("unexpected"));
    }

    #[test]
    fn recognises_help_and_version() {
        let help = vec!["--help".to_string()];
        let version = vec!["-V".to_string()];

        assert!(matches!(parse(&help, |_| None), Ok(Action::Help)));
        assert!(matches!(parse(&version, |_| None), Ok(Action::Version)));
    }

    #[test]
    fn help_lists_chat_only_when_the_feature_is_on() {
        let text = help().to_lowercase();

        assert_eq!(text.contains("chat"), cfg!(feature = "chat"));
        assert_eq!(text.contains("browser"), cfg!(feature = "chat"));
    }

    fn run_chat(args: &[&str]) -> Result<ChatOptions, String> {
        let mut argv: Vec<String> = vec!["chat".to_string()];
        argv.extend(args.iter().map(|arg| arg.to_string()));
        match parse(&argv, |_| None)? {
            Action::Chat(options) => Ok(*options),
            _ => Err("not a chat".to_string()),
        }
    }

    #[cfg(feature = "chat")]
    #[test]
    fn chat_defaults_every_flag() {
        let options = run_chat(&[]).unwrap();

        assert_eq!(options.llama_url.as_str(), "http://localhost:8081/");
        assert_eq!(options.listen.to_string(), "0.0.0.0:9000");
        assert_eq!(options.context_chars, 6_000);
        assert_eq!(options.max_tool_rounds, 4);
        assert_eq!(options.max_answer_tokens, 512);
        assert_eq!(options.temperature, None);
        assert_eq!(options.seed, None);
        assert_eq!(options.llama_api_key, None);
        assert_eq!(options.max_concurrent, 1);
        assert_eq!(options.max_queued, 4);
    }

    #[cfg(feature = "chat")]
    #[test]
    fn chat_accepts_generation_controls_and_api_key_flags() {
        let options = run_chat(&[
            "--max-answer-tokens",
            "256",
            "--temperature",
            "0.7",
            "--seed",
            "42",
            "--llama-api-key",
            "secret-token",
        ])
        .unwrap();

        assert_eq!(options.max_answer_tokens, 256);
        assert_eq!(options.temperature, Some(0.7));
        assert_eq!(options.seed, Some(42));
        assert_eq!(options.llama_api_key.as_deref(), Some("secret-token"));
        assert!(!format!("{options:?}").contains("secret-token"));
        assert!(format!("{options:?}").contains("[redacted]"));
    }

    #[cfg(feature = "chat")]
    #[test]
    fn chat_accepts_temperature_bounds() {
        assert_eq!(
            run_chat(&["--temperature", "0.0"]).unwrap().temperature,
            Some(0.0)
        );
        assert_eq!(
            run_chat(&["--temperature", "2.0"]).unwrap().temperature,
            Some(2.0)
        );
    }

    #[cfg(feature = "chat")]
    #[test]
    fn chat_rejects_invalid_generation_controls_and_empty_api_key() {
        assert!(
            run_chat(&["--max-answer-tokens", "0"])
                .unwrap_err()
                .contains("max-answer-tokens")
        );
        for bad in ["-0.1", "2.1", "NaN", "inf", "warm"] {
            assert!(
                run_chat(&["--temperature", bad])
                    .unwrap_err()
                    .contains("temperature"),
                "{bad}"
            );
        }
        assert!(run_chat(&["--seed", "-1"]).unwrap_err().contains("seed"));
        assert!(run_chat(&["--seed", "abc"]).unwrap_err().contains("seed"));
        assert!(
            run_chat(&["--llama-api-key", ""])
                .unwrap_err()
                .contains("llama-api-key")
        );
    }

    #[cfg(feature = "chat")]
    #[test]
    fn chat_reads_generation_controls_and_api_key_from_the_environment() {
        let argv = vec!["chat".to_string()];
        let options = match parse(&argv, |name| match name {
            "KIWIX_MAX_ANSWER_TOKENS" => Some("128".to_string()),
            "KIWIX_TEMPERATURE" => Some("0.5".to_string()),
            "KIWIX_SEED" => Some("99".to_string()),
            "KIWIX_LLAMA_API_KEY" => Some("env-key".to_string()),
            _ => None,
        })
        .unwrap()
        {
            Action::Chat(options) => options,
            _ => panic!("expected a chat"),
        };

        assert_eq!(options.max_answer_tokens, 128);
        assert_eq!(options.temperature, Some(0.5));
        assert_eq!(options.seed, Some(99));
        assert_eq!(options.llama_api_key.as_deref(), Some("env-key"));
    }

    #[cfg(feature = "chat")]
    #[test]
    fn chat_treats_empty_optional_environment_variables_as_unset() {
        let argv = vec!["chat".to_string()];
        let options = match parse(&argv, |name| match name {
            "KIWIX_TEMPERATURE" | "KIWIX_SEED" | "KIWIX_LLAMA_API_KEY" => Some(String::new()),
            _ => None,
        })
        .unwrap()
        {
            Action::Chat(options) => options,
            _ => panic!("expected a chat"),
        };

        assert_eq!(options.temperature, None);
        assert_eq!(options.seed, None);
        assert_eq!(options.llama_api_key, None);
    }

    #[cfg(feature = "chat")]
    #[test]
    fn chat_lowers_the_article_cap_unless_it_is_given() {
        use kiwix_agent::config::CHAT_MAX_ARTICLE_CHARS;

        assert_eq!(
            run_chat(&[]).unwrap().kiwix.max_article_chars,
            CHAT_MAX_ARTICLE_CHARS
        );
        assert_eq!(
            run_chat(&["--max-article-chars", "500"])
                .unwrap()
                .kiwix
                .max_article_chars,
            500
        );
    }

    #[cfg(feature = "chat")]
    #[test]
    fn chat_rejects_an_https_llama_url_because_this_build_has_no_tls() {
        let err = run_chat(&["--llama-url", "https://llama.example.org"]).unwrap_err();

        assert!(err.contains("must be an http:// URL"), "{err}");
    }

    #[cfg(feature = "chat")]
    #[test]
    fn a_rejected_llama_url_names_its_own_flag() {
        let llama = run_chat(&["--llama-url", "https://llama.example.org"]).unwrap_err();

        assert!(llama.contains("--llama-url"), "{llama}");
        assert!(llama.contains(DEFAULT_LLAMA_URL), "{llama}");
        assert!(!llama.contains("Kiwix"), "{llama}");
    }

    #[test]
    fn a_rejected_kiwix_url_names_its_own_flag() {
        let kiwix = run(&["--kiwix-url", "https://kiwix.example.org"]).unwrap_err();

        assert!(kiwix.contains("--kiwix-url"), "{kiwix}");
        assert!(kiwix.contains(DEFAULT_KIWIX_URL), "{kiwix}");
    }

    #[cfg(feature = "chat")]
    #[test]
    fn chat_rejects_a_listen_address_that_is_not_host_and_port() {
        assert!(
            run_chat(&["--listen", "9000"])
                .unwrap_err()
                .contains("listen")
        );
    }

    #[test]
    fn a_missing_chat_feature_is_reported_before_any_chat_flag_is_checked() {
        let err = run_chat(&["--listen", "9000"]).unwrap_err();

        if cfg!(feature = "chat") {
            assert!(err.contains("listen"), "{err}");
        } else {
            assert!(err.contains("no chat mode"), "{err}");
        }
    }

    #[cfg(feature = "chat")]
    #[test]
    fn chat_rejects_zero_concurrency_and_zero_rounds() {
        assert!(
            run_chat(&["--max-concurrent", "0"])
                .unwrap_err()
                .contains("max-concurrent")
        );
        assert!(
            run_chat(&["--max-tool-rounds", "0"])
                .unwrap_err()
                .contains("max-tool-rounds")
        );
    }

    #[cfg(feature = "chat")]
    #[test]
    fn chat_reads_the_llama_url_from_the_environment() {
        let argv = vec!["chat".to_string()];
        let options = match parse(&argv, |name| {
            (name == "LLAMA_URL").then(|| "http://from-env:9999".to_string())
        })
        .unwrap()
        {
            Action::Chat(options) => options,
            _ => panic!("expected a chat"),
        };

        assert_eq!(options.llama_url.as_str(), "http://from-env:9999/");
    }

    #[test]
    fn a_bare_invocation_prints_help_instead_of_picking_a_mode() {
        let argv: Vec<String> = Vec::new();

        assert!(matches!(parse(&argv, |_| None), Ok(Action::Help)));
    }

    #[test]
    fn each_mode_needs_its_own_subcommand() {
        let mcp = vec!["mcp".to_string()];
        let chat = vec!["chat".to_string()];

        assert!(matches!(parse(&mcp, |_| None), Ok(Action::Mcp(_))));
        if cfg!(feature = "chat") {
            assert!(matches!(parse(&chat, |_| None), Ok(Action::Chat(_))));
        } else {
            assert!(parse(&chat, |_| None).unwrap_err().contains("no chat mode"));
        }
    }

    #[test]
    fn rejects_an_unknown_subcommand_and_a_leading_flag() {
        let unknown = vec!["serve".to_string()];
        let flag_first = vec!["--kiwix-url".to_string(), "http://a:1".to_string()];

        assert!(parse(&unknown, |_| None).unwrap_err().contains("serve"));
        assert!(
            parse(&flag_first, |_| None)
                .unwrap_err()
                .contains("unexpected")
        );
    }
}
