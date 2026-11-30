# Internals

## How it talks to Kiwix

Search reads `/search?...&format=xml` as the OpenSearch feed it is, rather than scraping the HTML
viewer page. The catalogue comes from `/catalog/v2/entries` as OPDS Atom, which is what carries
each book's usable `Name`. It is cached for a minute: the feed only changes when kiwix-serve
restarts with other ZIMs, and without the cache the recovery text after a refused all-books
search would re-download megabytes of XML. The plain `/catalog` endpoint does not exist, and the
UUID it would be tempting to use is rejected by `books.name`. Articles come from the public
`/raw/<book>/content/<path>`, falling back to the private `/content/<book>/<path>` on a 404 because
a book root has no `/raw` form, and are rendered through an html5ever DOM.

## Context budget

Chat history is budgeted in English-character equivalents (`chat::history::cost`) rather than raw
UTF-8 bytes or real tokens. Bundling a tokenizer would add binary weight and still disagree with
whatever GGUF model `llama-server` is serving, while calling `/tokenize` would add an extra round
trip per turn. Counting ASCII characters as 1 and non-ASCII scalar values as 4 tracks the rough
ratio between English (~4 chars/token) and CJK/Cyrillic (~1 char/token), slightly overestimating
accented Latin on the safe side, and keeps `History`'s running total O(1) per push.

Before turns are budgeted in `web::State::new`, the server deducts both the fixed prompt overhead
(system prompt + tool schemas, measured with the same `cost` function) and an answer reserve of a
quarter of `--context-chars` (floored at 512), since the generated reply shares the same context
window. The HTTP body cap on `/chat` (`max_question_bytes`) stays in raw bytes because it bounds
request parsing rather than token count.

## Footprint

The Pi Zero 2W has 512 MB of RAM and boots off an SD card, so the build is tuned for size and idle
memory rather than throughput:

- `opt-level = "s"` with fat LTO, one codegen unit, and symbols stripped. Panics unwind (the
  default) rather than abort: `KiwixServer::render` runs html5ever and html2text inside
  `spawn_blocking` so a panic on one malformed article fails that tool call instead of taking down
  the server. html5ever alone is built `-O3`: it parses every article, and the exception costs
  16 KB of binary.
- A current-thread tokio runtime, in both modes. Stdio serves a single MCP client, and a chat turn
  spends its time waiting on llama-server rather than on a core, so a worker pool sized to the core
  count would only cost thread stacks.
- reqwest without TLS, HTTP/2 or charset decoding, which keeps rustls and its bundled crypto
  library out of the tree. Bodies are streamed and decoded as UTF-8, which is all kiwix-serve emits.
- The binary parses its own arguments and writes its own log lines instead of pulling in clap and
  tracing-subscriber.

Measured on development machines, not the Pi itself, since target triple, libc and linker
differences make cross-platform figures unreliable:

- **Release binary (x86_64 Linux): 3,775,296 bytes** with both modes, **3,552,720 bytes** built
  `--no-default-features` (about 6% smaller because `reqwest` already pulls `hyper`, `hyper-util`,
  `bytes`, `http-body-util` and `futures-util`, so all five stay either way; the gap is only
  `src/web/`, `src/chat/`, the embedded page, and hyper's server half). Keeping unwind tables
  instead of `panic = "abort"` adds 452,528 bytes to the default build (up from 3,322,768) and
  407,072 bytes to the MCP-only build (up from 3,145,648).
- **Idle RSS (arm64 macOS): 2,768 KB** in chat mode, steady from 3 to 30 seconds after start. It
  rises to 2,944 KB after serving one page request.

## Tests and CI

Run the same checks CI runs before opening a pull request:

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo clippy --locked --all-targets --no-default-features -- -D warnings
cargo test --locked --all-features
cargo test --locked --no-default-features
cargo deny check   # optional locally; requires cargo-deny
```

The two `--no-default-features` lines guard the MCP-only build. `tests/chat.rs` and `tests/web.rs`
open with `#![cfg(feature = "chat")]`, so with the feature off they compile down to empty test
binaries instead of being skipped by cargo; `tests/integration.rs` runs in both configurations.
Without the light clippy run, a stale import in `src/main.rs` would surface only when someone
finally tried the build.

`.github/workflows/ci.yml` runs the commands above on pushes to `main` and pull requests, along
with an MSRV check against the `rust-version` pinned in `Cargo.toml`, `cargo-deny` against
`deny.toml` (advisories, minimal license allow-list, duplicate versions, crates.io-only sources),
and non-pushing builds of the `mcp` and `chat` Docker targets. Crate-wide lints — including
`unsafe_code = "forbid"` — live in `Cargo.toml` under `[lints]` so they apply uniformly to the
library, binary and integration tests.

`tests/fixtures/` holds payloads captured verbatim from a live Kiwix instance: an OpenSearch feed,
an OPDS feed, a rejection body, and two ZIM articles with very different markup. `tests/integration.rs`
replays those through a `wiremock` stub and matches on the query parameters, so a regression in the
request shape fails the build instead of showing up as empty results at runtime. `tests/chat.rs`
stubs llama-server the same way, and `tests/web.rs` drives the routes, the queue and the sessions.
