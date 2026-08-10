# Kiwix MCP server

An MCP server that reads offline Wikipedia, and any other ZIM archive, out of a local
[Kiwix](https://www.kiwix.org/) server.

## Why

The goal is to hand a small local LLM a usable grip on the Kiwix HTTP API. A tiny model should not
have to assemble URLs, remember that the search parameter is `pageLength`, or parse an OPDS Atom
feed. It gets three tools instead, and the server does the rest.

This is one piece of a fully offline stack meant to run on a Raspberry Pi Zero 2W: `kiwix-serve`
holds the ZIM archives, this binary sits in the middle as the MCP layer, and a tiny LLM sits on top.
Nothing leaves the device. The server itself speaks JSON-RPC over stdio and HTTP to Kiwix, and needs
no other runtime.

Endpoints and parameters follow the
[official kiwix-serve HTTP API](https://kiwix-tools.readthedocs.io/en/latest/kiwix-serve.html#http-api).

## Prerequisites

A running `kiwix-serve` with at least one ZIM file.

```bash
brew install kiwix-tools          # macOS
sudo apt-get install kiwix-tools  # Debian/Ubuntu/Raspberry Pi OS

curl -LO https://download.kiwix.org/zim/wikipedia/wikipedia_en_climate-change_mini_2026-07.zim
kiwix-serve --port=8080 wikipedia_en_climate-change_mini_2026-07.zim
```

## Build and run

```bash
cargo build --release             # binary at target/release/kiwix-mcp-server

kiwix-mcp-server                                  # talks to http://localhost:8080
kiwix-mcp-server --kiwix-url http://nas.local:80
```

| Flag | Environment variable | Default |
| --- | --- | --- |
| `--kiwix-url` | `KIWIX_URL` | `http://localhost:8080` |
| `--timeout-secs` | `KIWIX_TIMEOUT_SECS` | `30` (at least 1) |
| `--max-article-chars` | `KIWIX_MAX_ARTICLE_CHARS` | `10000` (at least 1) |

`--kiwix-url` has to be an `http://` URL. The binary carries no TLS, since kiwix-serve runs on the
same device, so an `https://` base URL is refused at startup rather than failing on every request.

Logs go to stderr, stdout carries the JSON-RPC stream. `RUST_LOG=debug` prints every outgoing
Kiwix URL; anything else is off.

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

That comes to a 2.5 MB binary holding around 2.7 MB resident across two threads while idle, measured
on aarch64 macOS rather than on the Pi itself.

Client configuration:

```json
{
  "mcpServers": {
    "kiwix-mcp-server": {
      "command": "/path/to/target/release/kiwix-mcp-server",
      "args": ["--kiwix-url", "http://localhost:8080"]
    }
  }
}
```

## Tools

`list_books` takes no arguments and lists the books on the server with the `Name` the other two
tools expect as `book`. It asks for 100 and reports how many the server held back, because the
full listing for a large public instance runs to megabytes of XML that no model can usefully read.

`search_articles` takes `query`, plus an optional `book` and `limit` (default 10, clamped to the
documented `pageLength` ceiling of 140). Without `book` it searches everything, which a server
started with `--searchLimit` may refuse past its configured number of books. When that happens the
tool quotes the server's reason and lists up to 50 book names to pick from.

`get_article` takes a `url`, either a `/content/<book>/<path>` URL from `search_articles`, an
absolute URL on the configured server, or a bare article path combined with `book`. The answer is
the article rendered as text under an `# H1` title, with scripts, styles, navigation and edit links
stripped. Long articles come back in slices of `--max-article-chars` characters, cut at a paragraph
break when one falls near the limit; the notice at the end of a slice names the `offset` to pass
for the next one. A full Wikipedia article runs to some 27,000 tokens, which no small model's
context survives in one piece.

A `url` pointing anywhere other than `--kiwix-url` is refused, scheme and port included. The model
choosing that argument has usually just read an article, and article text is not trustworthy input
since a ZIM can hold any scraped site. Unchecked, text inside an article could talk the model into
fetching a cloud metadata endpoint or an intranet page and reading the reply back out. Redirects
obey the same rule: kiwix-serve may redirect within itself, a book root to its main page for
instance, but the request stops at any `Location` header that points off the configured origin.

## How it talks to Kiwix

Search reads `/search?...&format=xml` as the OpenSearch feed it is, rather than scraping the HTML
viewer page. The catalogue comes from `/catalog/v2/entries` as OPDS Atom, which is what carries
each book's usable `Name`. It is cached for a minute: the feed only changes when kiwix-serve
restarts with other ZIMs, and without the cache the recovery text after a refused all-books
search would re-download megabytes of XML. The plain `/catalog` endpoint does not exist, and the
UUID it would be tempting to use is rejected by `books.name`. Articles come from the public `/raw/<book>/content/<path>` and are
rendered through an html5ever DOM.

## Tests

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

`tests/fixtures/` holds payloads captured verbatim from a live Kiwix instance: an OpenSearch feed,
an OPDS feed, a rejection body, and two ZIM articles with very different markup. The integration
tests replay those through a `wiremock` stub and match on the query parameters, so a regression in
the request shape fails the build instead of showing up as empty results at runtime.

## License

MIT.
