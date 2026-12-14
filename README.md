# kiwix-agent

[![CI](https://github.com/RubenVP2/kiwix-agent/actions/workflows/ci.yml/badge.svg)](https://github.com/RubenVP2/kiwix-agent/actions/workflows/ci.yml)

kiwix-agent is an MCP server that hands a client three tools for reading offline Wikipedia, or any
other ZIM archive, out of a local [Kiwix](https://www.kiwix.org/) server. Its second mode turns the
same binary into a browser [chat page](doc/chat.md) driven by a local LLM.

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

## Quickstart

```bash
cargo build --release --no-default-features    # MCP alone; drop the flag for chat mode too
./target/release/kiwix-agent mcp               # talks to http://localhost:8080
```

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

See [doc/mcp.md](doc/mcp.md) for the flags, the environment variables and the two build commands.
Both modes wrap the same three tools:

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
HTTP hop between the two, and tool results handed to the model are wrapped in `<tool_result>`
delimiters so article text is treated as untrusted reference data.

## Documentation

| | |
| --- | --- |
| [doc/mcp.md](doc/mcp.md) | stdio mode: flags, environment, build variants |
| [doc/chat.md](doc/chat.md) | the browser chat page and the local LLM behind it |
| [doc/docker.md](doc/docker.md) | the compose stack, and running MCP without it |
| [doc/zim.md](doc/zim.md) | choosing an archive, and why an answer came back empty |
| [doc/evals.md](doc/evals.md) | end-to-end evaluation harness against a live model |
| [doc/internals.md](doc/internals.md) | Kiwix HTTP usage, footprint, tests, CI |

## License

MIT.
