# kiwix-agent

One binary that reads offline Wikipedia, and any other ZIM archive, out of a local
[Kiwix](https://www.kiwix.org/) server. `kiwix-agent mcp` speaks MCP over stdio to any client;
`kiwix-agent chat` serves a browser chat page driven by a local LLM.

Chat mode, the Docker stack, and the rest live in [doc/](doc/).

## Why

The goal is to hand a small local LLM a usable grip on the Kiwix HTTP API. A tiny model should not
have to assemble URLs, remember that the search parameter is `pageLength`, or parse an OPDS Atom
feed. It gets three tools instead (see [Tools](#tools)), and this binary does the rest.

Endpoints and parameters follow the
[official kiwix-serve HTTP API](https://kiwix-tools.readthedocs.io/en/latest/kiwix-serve.html#http-api).

## Prerequisites

A running `kiwix-serve` with at least one ZIM file, for both modes:

```bash
brew install kiwix-tools          # macOS
sudo apt-get install kiwix-tools  # Debian/Ubuntu/Raspberry Pi OS

curl -LO https://download.kiwix.org/zim/wikipedia/wikipedia_en_climate-change_mini_2026-07.zim
kiwix-serve --port=8080 wikipedia_en_climate-change_mini_2026-07.zim
```

That archive is a climate change selection, which is also the boundary of what the agent can answer.
[Choosing a ZIM](doc/zim.md) covers the other ones and the mistakes they save you.

## MCP stdio mode

The original mode: JSON-RPC over stdio for any MCP client, one process per client, no networking
involved.

```mermaid
flowchart LR
    subgraph modes["One binary, two modes"]
        direction TB
        mcp["kiwix-agent mcp<br/>stdio MCP server"]
        chat["kiwix-agent chat<br/>web page + tool loop"]
    end
    client["Any MCP client"] -->|JSON-RPC over stdio| mcp
    browser["Any browser on the LAN"] -->|HTTP| chat
    mcp --> tools["search_articles · get_article · list_books"]
    chat --> tools
    tools --> kiwix["kiwix-serve"]
```

```bash
cargo build --release             # binary at target/release/kiwix-agent

kiwix-agent mcp                                  # talks to http://localhost:8080
kiwix-agent mcp --kiwix-url http://nas.local:80
```

| Flag | Environment variable | Default |
| --- | --- | --- |
| `--kiwix-url` | `KIWIX_URL` | `http://localhost:8080` |
| `--timeout-secs` | `KIWIX_TIMEOUT_SECS` | `30` (at least 1) |
| `--max-article-chars` | `KIWIX_MAX_ARTICLE_CHARS` | `10000` (at least 1) |

`--kiwix-url` has to be an `http://` URL. The binary carries no TLS, since kiwix-serve runs on the
same device, so an `https://` base URL is refused at startup rather than failing on every request.
The same rule applies to `--llama-url` in chat mode.

Logs go to stderr, stdout carries the JSON-RPC stream. `RUST_LOG=debug` prints every outgoing
Kiwix URL; anything else is off.

Client configuration:

```json
{
  "mcpServers": {
    "kiwix-agent": {
      "command": "/path/to/target/release/kiwix-agent",
      "args": ["mcp", "--kiwix-url", "http://localhost:8080"]
    }
  }
}
```

The subcommand is required: `kiwix-agent` with no arguments prints help instead of starting a mode.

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

Chat mode calls these same three tools in-process, over the same guardrails: there's no separate
HTTP hop between the two.

## License

MIT.
