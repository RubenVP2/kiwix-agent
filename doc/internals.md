# Internals

## How it talks to Kiwix

Search reads `/search?...&format=xml` as the OpenSearch feed it is, rather than scraping the HTML
viewer page. The catalogue comes from `/catalog/v2/entries` as OPDS Atom, which is what carries
each book's usable `Name`. It is cached for a minute: the feed only changes when kiwix-serve
restarts with other ZIMs, and without the cache the recovery text after a refused all-books
search would re-download megabytes of XML. The plain `/catalog` endpoint does not exist, and the
UUID it would be tempting to use is rejected by `books.name`. Articles come from the public `/raw/<book>/content/<path>` and are
rendered through an html5ever DOM.

## Footprint

The Pi Zero 2W has 512 MB of RAM and boots off an SD card, so the build is tuned for size and idle
memory rather than throughput:

- `opt-level = "s"` with fat LTO, one codegen unit, `panic = "abort"` and symbols stripped.
  html5ever alone is built `-O3`: it parses every article, and the exception costs 16 KB of
  binary.
- A current-thread tokio runtime. The server talks to one MCP client over stdio, so a worker pool
  sized to the core count would only cost thread stacks.
- reqwest without TLS, HTTP/2 or charset decoding, which keeps rustls and its bundled crypto
  library out of the tree. Bodies are streamed and decoded as UTF-8, which is all kiwix-serve emits.
- The binary parses its own arguments and writes its own log lines instead of pulling in clap and
  tracing-subscriber.

Measured on an arm64 macOS development machine, not the Pi itself, since target triple, libc and
linker differences make cross-platform figures unreliable:

- **Release binary: 2,640,656 bytes** with both modes, **2,507,936 bytes** built
  `--no-default-features`. The difference is `src/web/`, `src/chat/`, the embedded page, and
  hyper's server half.

`--no-default-features` does not thin the dependency tree. `reqwest` already pulls `hyper`,
`hyper-util`, `bytes`, `http-body-util` and `futures-util`, so all five stay either way; what the
feature drops is this crate's own web and chat code and the `server` half of hyper, which nothing
else asks for.

- **Idle RSS: 2,800 KB** in chat mode, steady from 3 to 30 seconds after start. It rises to
  2,976 KB after serving one page request.

## Tests

```bash
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --no-default-features -- -D warnings
cargo build --release --no-default-features
```

The two `--no-default-features` lines are the only guard on the MCP-only build. `tests/chat.rs` and
`tests/web.rs` open with `#![cfg(feature = "chat")]`, so with the feature off they compile down to
empty test binaries instead of being skipped by cargo; `tests/integration.rs` runs in both
configurations. Without the light clippy run, a stale import in `src/main.rs` would surface only when
someone finally tried the build.

`tests/fixtures/` holds payloads captured verbatim from a live Kiwix instance: an OpenSearch feed,
an OPDS feed, a rejection body, and two ZIM articles with very different markup. The integration
tests replay those through a `wiremock` stub and match on the query parameters, so a regression in
the request shape fails the build instead of showing up as empty results at runtime.
