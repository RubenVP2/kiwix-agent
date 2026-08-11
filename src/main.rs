use std::time::Duration;

use rmcp::{ServiceExt, transport::stdio};
use url::Url;

use kiwix_mcp_server::config::{
    DEFAULT_KIWIX_URL, DEFAULT_MAX_ARTICLE_CHARS, DEFAULT_TIMEOUT_SECS,
};
use kiwix_mcp_server::{Config, KiwixServer, log_info};

// Debug only under test: the release binary has no use for the formatting code.
#[cfg_attr(test, derive(Debug))]
struct Options {
    kiwix_url: Url,
    timeout: Duration,
    max_article_chars: usize,
}

enum Action {
    Run(Options),
    Help,
    Version,
}

fn help() -> String {
    format!(
        "MCP server exposing offline ZIM content served by kiwix-serve.\n\n\
         Usage: kiwix-mcp-server [OPTIONS]\n\n\
         Options:\n\
         \x20 --kiwix-url <URL>          Base URL of kiwix-serve [env: KIWIX_URL] [default: {DEFAULT_KIWIX_URL}]\n\
         \x20 --timeout-secs <SECS>      Request timeout, at least 1 [env: KIWIX_TIMEOUT_SECS] [default: {DEFAULT_TIMEOUT_SECS}]\n\
         \x20 --max-article-chars <N>    Longest article page get_article returns, at least 1 [env: KIWIX_MAX_ARTICLE_CHARS] [default: {DEFAULT_MAX_ARTICLE_CHARS}]\n\
         \x20 -h, --help                 Print help\n\
         \x20 -V, --version              Print version\n"
    )
}

// A flag wins over its environment variable, which in turn wins over the default.
fn parse<F>(argv: &[String], env: F) -> Result<Action, String>
where
    F: Fn(&str) -> Option<String>,
{
    let mut url_arg = None;
    let mut timeout_arg = None;
    let mut article_chars_arg = None;
    let mut index = 0;

    while index < argv.len() {
        let arg = argv[index].as_str();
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
            other => return Err(format!("unexpected argument `{other}`; try --help")),
        };

        *slot = Some(match inline {
            Some(value) => value.to_string(),
            None => {
                let value = argv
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

    Ok(Action::Run(Options {
        kiwix_url: http_url(&raw_url)?,
        timeout: Duration::from_secs(timeout_secs(raw_timeout.as_deref())?),
        max_article_chars: article_chars(raw_article_chars.as_deref())?,
    }))
}

fn http_url(raw: &str) -> Result<Url, String> {
    let url: Url = raw
        .parse()
        .map_err(|err: url::ParseError| format!("`{raw}` is not a valid URL: {err}"))?;

    // This build carries no TLS, so an https base URL would fail on every request rather than here.
    if url.scheme() != "http" {
        return Err(format!(
            "`{}` is not a supported scheme: the Kiwix base URL must be an http:// URL, \
             e.g. {DEFAULT_KIWIX_URL}",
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

// Zero would page every article into nothing but notices.
fn article_chars(raw: Option<&str>) -> Result<usize, String> {
    let Some(raw) = raw else {
        return Ok(DEFAULT_MAX_ARTICLE_CHARS);
    };

    match raw.trim().parse::<usize>() {
        Ok(chars) if chars >= 1 => Ok(chars),
        Ok(_) => Err("`--max-article-chars` must be at least 1".to_string()),
        Err(err) => Err(format!("`--max-article-chars` is not a number: {err}")),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();

    let options = match parse(&argv, |name| std::env::var(name).ok()) {
        Ok(Action::Run(options)) => options,
        Ok(Action::Help) => return print!("{}", help()),
        Ok(Action::Version) => return println!("kiwix-mcp-server {}", env!("CARGO_PKG_VERSION")),
        Err(message) => {
            eprintln!("error: {message}");
            std::process::exit(2);
        }
    };

    kiwix_mcp_server::log::init_from_env();

    let config = Config::new(options.kiwix_url)
        .with_timeout(options.timeout)
        .with_max_article_chars(options.max_article_chars);
    log_info!(
        "Kiwix MCP server on stdio, reading from {}",
        config.base_url
    );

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

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Options, String> {
        let argv: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        match parse(&argv, |_| None)? {
            Action::Run(options) => Ok(options),
            _ => Err("not a run".to_string()),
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
        let argv: Vec<String> = Vec::new();
        let from_env = match parse(&argv, |name| {
            (name == "KIWIX_URL").then(|| "http://from-env:9000".to_string())
        })
        .unwrap()
        {
            Action::Run(options) => options,
            _ => panic!("expected a run"),
        };

        assert_eq!(from_env.kiwix_url.as_str(), "http://from-env:9000/");
        assert_eq!(
            run(&[]).unwrap().kiwix_url.as_str(),
            "http://localhost:8080/"
        );
    }

    #[test]
    fn reads_the_timeout_and_article_cap_from_the_environment() {
        let argv: Vec<String> = Vec::new();
        let options = match parse(&argv, |name| match name {
            "KIWIX_TIMEOUT_SECS" => Some("7".to_string()),
            "KIWIX_MAX_ARTICLE_CHARS" => Some("1234".to_string()),
            _ => None,
        })
        .unwrap()
        {
            Action::Run(options) => options,
            _ => panic!("expected a run"),
        };

        assert_eq!(options.timeout, Duration::from_secs(7));
        assert_eq!(options.max_article_chars, 1234);
    }

    #[test]
    fn prefers_the_flag_over_the_environment() {
        let argv = vec!["--kiwix-url".to_string(), "http://flag:1".to_string()];
        let options = match parse(&argv, |name| {
            (name == "KIWIX_URL").then(|| "http://env:2".to_string())
        })
        .unwrap()
        {
            Action::Run(options) => options,
            _ => panic!("expected a run"),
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
        use kiwix_mcp_server::config::DEFAULT_MAX_ARTICLE_CHARS;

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
}
