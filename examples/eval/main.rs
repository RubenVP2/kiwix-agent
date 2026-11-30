mod score;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;
use url::Url;

use kiwix_agent::Config;
use kiwix_agent::chat::history::History;
use kiwix_agent::chat::{Chat, Update};
use kiwix_agent::config::{
    CHAT_MAX_ARTICLE_CHARS, DEFAULT_CONTEXT_CHARS, DEFAULT_KIWIX_URL, DEFAULT_LLAMA_URL,
    DEFAULT_MAX_TOOL_ROUNDS, DEFAULT_TIMEOUT_SECS, MIN_TURN_CHARS,
};
use score::{Case, Observation, Score, meets_threshold, pass_rate, score_case};

const DEFAULT_QUESTIONS: &str = "evals/questions.json";
const DEFAULT_MIN_PASS: f64 = 0.8;

#[derive(Debug)]
struct Options {
    kiwix_url: Url,
    llama_url: Url,
    questions: PathBuf,
    min_pass: f64,
    filter: Option<String>,
    json: bool,
    timeout: Duration,
    max_article_chars: usize,
    context_chars: usize,
    max_tool_rounds: u32,
}

#[derive(Debug)]
enum Action {
    Run(Box<Options>),
    Help,
}

#[derive(Debug, Serialize)]
struct CaseReport {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    book: Option<String>,
    passed: bool,
    latency_ms: u64,
    tools: Vec<String>,
    reasons: Vec<String>,
    answer: String,
}

#[derive(Debug, Serialize)]
struct Report {
    kiwix_url: String,
    llama_url: String,
    passed: usize,
    total: usize,
    pass_rate: f64,
    min_pass: f64,
    ok: bool,
    results: Vec<CaseReport>,
}

fn help() -> String {
    format!(
        "Run end-to-end evaluation questions against live kiwix-serve and llama-server.\n\n\
         Usage: cargo run --example eval -- [OPTIONS]\n\n\
         Options:\n\
         \x20 --kiwix-url <URL>          Base URL of kiwix-serve [env: KIWIX_URL] [default: {DEFAULT_KIWIX_URL}]\n\
         \x20 --llama-url <URL>          Base URL of llama-server [env: LLAMA_URL] [default: {DEFAULT_LLAMA_URL}]\n\
         \x20 --questions <PATH>         JSON file of evaluation cases [env: EVAL_QUESTIONS] [default: {DEFAULT_QUESTIONS}]\n\
         \x20 --min-pass <RATE>          Minimum pass rate in 0.0..=1.0 to exit 0 [env: EVAL_MIN_PASS] [default: {DEFAULT_MIN_PASS}]\n\
         \x20 --filter <SUBSTRING>       Run only cases whose id contains this substring [env: EVAL_FILTER]\n\
         \x20 --json                     Print a JSON report instead of the summary table\n\
         \x20 --timeout-secs <SECS>      Kiwix request timeout, at least 1 [env: KIWIX_TIMEOUT_SECS] [default: {DEFAULT_TIMEOUT_SECS}]\n\
         \x20 --max-article-chars <N>    Longest article slice get_article returns [env: KIWIX_MAX_ARTICLE_CHARS] [default: {CHAT_MAX_ARTICLE_CHARS}]\n\
         \x20 --context-chars <N>        Character budget sent to llama-server [env: KIWIX_CONTEXT_CHARS] [default: {DEFAULT_CONTEXT_CHARS}]\n\
         \x20 --max-tool-rounds <N>      Fallback tool rounds when a case omits max_rounds [env: KIWIX_MAX_TOOL_ROUNDS] [default: {DEFAULT_MAX_TOOL_ROUNDS}]\n\
         \x20 -h, --help                 Print help\n"
    )
}

fn http_url(flag: &str, raw: &str, example: &str) -> Result<Url, String> {
    let url: Url = raw
        .parse()
        .map_err(|err: url::ParseError| format!("`{flag}`: `{raw}` is not a valid URL: {err}"))?;

    if url.scheme() != "http" {
        return Err(format!(
            "`{flag}`: `{}` is not a supported scheme, it must be an http:// URL, e.g. {example}",
            url.scheme()
        ));
    }

    Ok(url)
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

fn unit_rate(flag: &str, raw: Option<&str>, default: f64) -> Result<f64, String> {
    let Some(raw) = raw else {
        return Ok(default);
    };

    match raw.trim().parse::<f64>() {
        Ok(value) if value.is_finite() && (0.0..=1.0).contains(&value) => Ok(value),
        Ok(_) => Err(format!("`{flag}` must be between 0.0 and 1.0")),
        Err(err) => Err(format!("`{flag}` is not a number: {err}")),
    }
}

fn parse<F>(argv: &[String], env: F) -> Result<Action, String>
where
    F: Fn(&str) -> Option<String>,
{
    let mut kiwix_arg = None;
    let mut llama_arg = None;
    let mut questions_arg = None;
    let mut min_pass_arg = None;
    let mut filter_arg = None;
    let mut json = false;
    let mut timeout_arg = None;
    let mut article_chars_arg = None;
    let mut context_arg = None;
    let mut rounds_arg = None;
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
            "--json" => {
                if inline.is_some() {
                    return Err("`--json` does not take a value".to_string());
                }
                json = true;
                continue;
            }
            "--kiwix-url" => &mut kiwix_arg,
            "--llama-url" => &mut llama_arg,
            "--questions" => &mut questions_arg,
            "--min-pass" => &mut min_pass_arg,
            "--filter" => &mut filter_arg,
            "--timeout-secs" => &mut timeout_arg,
            "--max-article-chars" => &mut article_chars_arg,
            "--context-chars" => &mut context_arg,
            "--max-tool-rounds" => &mut rounds_arg,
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

    let raw_kiwix = kiwix_arg
        .or_else(|| env("KIWIX_URL"))
        .unwrap_or_else(|| DEFAULT_KIWIX_URL.to_string());
    let raw_llama = llama_arg
        .or_else(|| env("LLAMA_URL"))
        .unwrap_or_else(|| DEFAULT_LLAMA_URL.to_string());
    let raw_questions = questions_arg
        .or_else(|| env("EVAL_QUESTIONS"))
        .unwrap_or_else(|| DEFAULT_QUESTIONS.to_string());
    let raw_min_pass = min_pass_arg.or_else(|| env("EVAL_MIN_PASS"));
    let filter = filter_arg
        .or_else(|| env("EVAL_FILTER"))
        .filter(|value| !value.is_empty());

    Ok(Action::Run(Box::new(Options {
        kiwix_url: http_url("--kiwix-url", &raw_kiwix, DEFAULT_KIWIX_URL)?,
        llama_url: http_url("--llama-url", &raw_llama, DEFAULT_LLAMA_URL)?,
        questions: PathBuf::from(raw_questions),
        min_pass: unit_rate("--min-pass", raw_min_pass.as_deref(), DEFAULT_MIN_PASS)?,
        filter,
        json,
        timeout: Duration::from_secs(positive(
            "--timeout-secs",
            timeout_arg.or_else(|| env("KIWIX_TIMEOUT_SECS")).as_deref(),
            DEFAULT_TIMEOUT_SECS,
        )?),
        max_article_chars: positive(
            "--max-article-chars",
            article_chars_arg
                .or_else(|| env("KIWIX_MAX_ARTICLE_CHARS"))
                .as_deref(),
            CHAT_MAX_ARTICLE_CHARS,
        )?,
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
    })))
}

fn load_cases(path: &Path) -> Result<Vec<Case>, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|err| format!("could not read `{}`: {err}", path.display()))?;
    serde_json::from_str(&raw)
        .map_err(|err| format!("could not parse `{}` as JSON: {err}", path.display()))
}

// Kept in one function so changes to `Chat::new` or request options touch a single call site.
async fn run_case(
    config: &Config,
    llama_url: &Url,
    context_chars: usize,
    case: &Case,
    default_max_rounds: u32,
) -> Result<(Observation, Duration), String> {
    let max_rounds = case.max_rounds.unwrap_or(default_max_rounds);
    let chat = Chat::new(
        config,
        llama_url,
        max_rounds,
        kiwix_agent::chat::LlamaOptions::default(),
    )
    .map_err(|err| format!("could not initialize chat client: {err}"))?;
    let turn_budget = context_chars
        .saturating_sub(chat.fixed_chars())
        .max(MIN_TURN_CHARS);
    let mut history = History::new(turn_budget);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Update>(64);

    let start = Instant::now();
    let ((), obs) = tokio::join!(
        chat.answer(&mut history, case.question.clone(), tx),
        async move {
            let mut answer = String::new();
            let mut tools = Vec::new();
            let mut failed = None;

            while let Some(update) = rx.recv().await {
                match update {
                    Update::Queued(_) | Update::Done => {}
                    Update::Tool { name, .. } => tools.push(name),
                    Update::Token(chunk) => answer.push_str(&chunk),
                    Update::Failed(reason) => failed = Some(reason),
                }
            }

            Observation {
                answer,
                tools,
                failed,
            }
        }
    );

    Ok((obs, start.elapsed()))
}

fn format_table(report: &Report) -> String {
    let id_width = report
        .results
        .iter()
        .map(|row| row.id.len())
        .max()
        .unwrap_or(2)
        .max(2);
    let tools_width = report
        .results
        .iter()
        .map(|row| {
            if row.tools.is_empty() {
                1
            } else {
                row.tools.join(", ").len()
            }
        })
        .max()
        .unwrap_or(5)
        .max(5);

    let mut out = String::new();
    out.push_str(&format!(
        "{:<6}  {:<id_width$}  {:>8}  {:<tools_width$}  REASON\n",
        "STATUS", "ID", "LATENCY", "TOOLS",
    ));

    for row in &report.results {
        let status = if row.passed { "PASS" } else { "FAIL" };
        let latency = format!("{:.2}s", row.latency_ms as f64 / 1000.0);
        let tools = if row.tools.is_empty() {
            "-".to_string()
        } else {
            row.tools.join(", ")
        };
        let reason = if row.reasons.is_empty() {
            "-".to_string()
        } else {
            row.reasons.join("; ")
        };

        out.push_str(&format!(
            "{status:<6}  {:<id_width$}  {latency:>8}  {tools:<tools_width$}  {reason}\n",
            row.id,
        ));
    }

    out.push_str(&format!(
        "\nSummary: {}/{} passed ({:.1}%), threshold {:.1}%\n",
        report.passed,
        report.total,
        report.pass_rate * 100.0,
        report.min_pass * 100.0,
    ));
    out
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();

    let options = match parse(&argv, |name| std::env::var(name).ok()) {
        Ok(Action::Run(options)) => options,
        Ok(Action::Help) => return print!("{}", help()),
        Err(message) => {
            eprintln!("error: {message}");
            std::process::exit(2);
        }
    };

    kiwix_agent::log::init_from_env();

    let all_cases = match load_cases(&options.questions) {
        Ok(cases) => cases,
        Err(message) => {
            eprintln!("error: {message}");
            std::process::exit(2);
        }
    };

    let cases: Vec<Case> = match &options.filter {
        Some(pattern) => {
            let needle = pattern.to_lowercase();
            all_cases
                .into_iter()
                .filter(|case| case.id.to_lowercase().contains(&needle))
                .collect()
        }
        None => all_cases,
    };

    if cases.is_empty() {
        let detail = match &options.filter {
            Some(pattern) => format!("no eval cases matched filter `{pattern}`"),
            None => format!("`{}` contains no eval cases", options.questions.display()),
        };
        eprintln!("error: {detail}");
        std::process::exit(2);
    }

    let config = Config::new(options.kiwix_url.clone())
        .with_timeout(options.timeout)
        .with_max_article_chars(options.max_article_chars);

    let mut results = Vec::with_capacity(cases.len());
    let mut passed = 0usize;

    for case in &cases {
        let (obs, elapsed) = match run_case(
            &config,
            &options.llama_url,
            options.context_chars,
            case,
            options.max_tool_rounds,
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(message) => {
                eprintln!("error: {message}");
                std::process::exit(1);
            }
        };

        let Score {
            passed: case_passed,
            reasons,
        } = score_case(case, &obs);
        if case_passed {
            passed += 1;
        }

        results.push(CaseReport {
            id: case.id.clone(),
            book: case.book.clone(),
            passed: case_passed,
            latency_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            tools: obs.tools,
            reasons,
            answer: obs.answer,
        });
    }

    let total = results.len();
    let rate = pass_rate(passed, total);
    let ok = meets_threshold(passed, total, options.min_pass);
    let report = Report {
        kiwix_url: options.kiwix_url.to_string(),
        llama_url: options.llama_url.to_string(),
        passed,
        total,
        pass_rate: rate,
        min_pass: options.min_pass,
        ok,
        results,
    };

    if options.json {
        match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("error: could not serialize report: {err}");
                std::process::exit(1);
            }
        }
    } else {
        print!("{}", format_table(&report));
    }

    if !ok {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn defaults_match_the_chat_stack() {
        let Action::Run(options) = parse(&[], no_env).expect("defaults parse") else {
            panic!("expected Run");
        };

        assert_eq!(options.kiwix_url.as_str(), "http://localhost:8080/");
        assert_eq!(options.llama_url.as_str(), "http://localhost:8081/");
        assert_eq!(options.questions, PathBuf::from(DEFAULT_QUESTIONS));
        assert!((options.min_pass - DEFAULT_MIN_PASS).abs() < 1e-9);
        assert!(options.filter.is_none());
        assert!(!options.json);
        assert_eq!(options.max_article_chars, CHAT_MAX_ARTICLE_CHARS);
        assert_eq!(options.context_chars, DEFAULT_CONTEXT_CHARS);
        assert_eq!(options.max_tool_rounds, DEFAULT_MAX_TOOL_ROUNDS);
    }

    #[test]
    fn flags_override_environment_variables() {
        let env = |name: &str| match name {
            "KIWIX_URL" => Some("http://env-kiwix:8080".to_string()),
            "LLAMA_URL" => Some("http://env-llama:8081".to_string()),
            "EVAL_MIN_PASS" => Some("0.5".to_string()),
            "EVAL_FILTER" => Some("env-filter".to_string()),
            _ => None,
        };

        let Action::Run(options) = parse(
            &args(&[
                "--kiwix-url",
                "http://flag-kiwix:9080",
                "--min-pass=0.95",
                "--filter",
                "paris",
                "--json",
            ]),
            env,
        )
        .expect("flags parse") else {
            panic!("expected Run");
        };

        assert_eq!(options.kiwix_url.as_str(), "http://flag-kiwix:9080/");
        assert_eq!(options.llama_url.as_str(), "http://env-llama:8081/");
        assert!((options.min_pass - 0.95).abs() < 1e-9);
        assert_eq!(options.filter.as_deref(), Some("paris"));
        assert!(options.json);
    }

    #[test]
    fn invalid_min_pass_is_rejected() {
        assert!(parse(&args(&["--min-pass", "1.5"]), no_env).is_err());
        assert!(parse(&args(&["--min-pass", "-0.1"]), no_env).is_err());
        assert!(parse(&args(&["--min-pass", "NaN"]), no_env).is_err());
    }

    #[test]
    fn non_http_url_is_rejected() {
        assert!(parse(&args(&["--llama-url", "https://example.com"]), no_env).is_err());
    }

    #[test]
    fn help_flag_short_circuits() {
        assert!(matches!(
            parse(&args(&["--help"]), no_env).expect("help parses"),
            Action::Help
        ));
        assert!(help().contains("--min-pass"));
        assert!(help().contains("--filter"));
        assert!(help().contains("--json"));
    }

    #[test]
    fn table_format_prints_status_tools_latency_and_summary() {
        let report = Report {
            kiwix_url: "http://localhost:8080/".to_string(),
            llama_url: "http://localhost:8081/".to_string(),
            passed: 1,
            total: 2,
            pass_rate: 0.5,
            min_pass: 0.8,
            ok: false,
            results: vec![
                CaseReport {
                    id: "greenhouse-effect".to_string(),
                    book: None,
                    passed: true,
                    latency_ms: 1420,
                    tools: vec!["search_articles".to_string(), "get_article".to_string()],
                    reasons: vec![],
                    answer: "Heat is trapped in the atmosphere.".to_string(),
                },
                CaseReport {
                    id: "out-of-corpus-tesla".to_string(),
                    book: None,
                    passed: false,
                    latency_ms: 950,
                    tools: vec![],
                    reasons: vec!["expected tools [search_articles], got []".to_string()],
                    answer: "Tesla invented AC.".to_string(),
                },
            ],
        };

        let table = format_table(&report);
        assert!(table.contains("PASS"));
        assert!(table.contains("FAIL"));
        assert!(table.contains("1.42s"));
        assert!(table.contains("search_articles, get_article"));
        assert!(table.contains("Summary: 1/2 passed (50.0%), threshold 80.0%"));
    }
}
