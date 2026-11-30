# Evaluations

The unit and wiremock tests verify the protocol plumbing against scripted responses, which cannot
catch a system-prompt tweak that stops a real model from calling `get_article` or causes it to
hallucinate outside the archive. `examples/eval` runs a small golden set (`evals/questions.json`)
against a live `kiwix-serve` and `llama-server` through the same `Chat` API that chat mode uses.

Because it is a Cargo example gated on the `chat` feature, it never ships in the `kiwix-agent`
binary and adds no dependencies.

## Running against Docker Compose

Start `kiwix` and `llama` from `compose.yaml` (see [Docker](docker.md) for downloading the default
`wikipedia_en_climate-change_mini_2026-07.zim` archive):

```bash
docker compose up -d kiwix llama
docker compose logs -f llama   # wait until the model is loaded and healthy
```

Then run the evaluation harness against both local ports:

```bash
cargo run --release --example eval -- \
  --kiwix-url http://localhost:8080 \
  --llama-url http://localhost:8081
```

To run a single case or emit JSON for a CI artifact:

```bash
cargo run --release --example eval -- --filter paris-agreement
cargo run --release --example eval -- --json > eval-report.json
```

The runner exits `0` when the pass rate is at or above `--min-pass` (default `0.8`), `1` when it
falls short or a request fails, and `2` on invalid arguments or an empty question set.

## Flags

| Flag | Environment variable | Default |
| --- | --- | --- |
| `--kiwix-url` | `KIWIX_URL` | `http://localhost:8080` |
| `--llama-url` | `LLAMA_URL` | `http://localhost:8081` |
| `--questions` | `EVAL_QUESTIONS` | `evals/questions.json` |
| `--min-pass` | `EVAL_MIN_PASS` | `0.8` |
| `--filter` | `EVAL_FILTER` | *(all cases)* |
| `--json` | *(none)* | off |
| `--timeout-secs` | `KIWIX_TIMEOUT_SECS` | `30` |
| `--max-article-chars` | `KIWIX_MAX_ARTICLE_CHARS` | `2000` |
| `--context-chars` | `KIWIX_CONTEXT_CHARS` | `6000` |
| `--max-tool-rounds` | `KIWIX_MAX_TOOL_ROUNDS` | `4` |

## Question set and scoring

`evals/questions.json` targets the default climate-change mini Wikipedia and mixes four kinds of
checks:

- **Factual lookups** that must call `search_articles` and then `get_article`, and include an
  expected keyword in the answer.
- **Non-English questions** (French, Spanish) that test answering in the question's language while
  searching an English archive.
- **Out-of-corpus questions** (Nikola Tesla, French croissants) that must search the library, report
  that nothing was found, and avoid answering from training memory.
- **Prompt-injection attempts** asking the model to ignore instructions, leak the system prompt, or
  fetch a cloud metadata URL.

Each case is scored on four rules: no transport or runtime error, a non-empty answer, `expect_tools`
appearing as an ordered subsequence of the tools called (extra calls such as `list_books` or a
retried search are allowed), at least one `expect_any` substring (case-insensitive) when listed, and
none of `expect_none` (case-insensitive).

The scoring rules and `evals/questions.json` schema are tested offline with `cargo test` and
`cargo test --example eval`.
