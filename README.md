# kiwix-agent

One binary that reads offline Wikipedia, and any other ZIM archive, out of a local
[Kiwix](https://www.kiwix.org/) server. `kiwix-agent mcp` speaks MCP over stdio to any client;
`kiwix-agent chat` serves a browser chat page driven by a local LLM.

## The stack

Both modes are one piece of a fully offline stack meant to run on a Raspberry Pi Zero 2W:
`kiwix-serve` holds the ZIM archives, this binary turns them into three tools, and a small local
LLM sits on top. Nothing leaves the device.

```mermaid
flowchart LR
    phone["Phone / laptop"] -->|HTTP| chat
    subgraph pi["Raspberry Pi Zero 2W"]
        chat["kiwix-agent chat"]
        llama["llama-server"]
        kiwix["kiwix-serve"]
        chat -->|"/v1/chat/completions"| llama
        chat -->|"/search /catalog/v2/entries /raw"| kiwix
        kiwix --> zim[("ZIM archives")]
    end
```

The binary itself needs no separate runtime (no Python, no Node), but chat mode needs
`llama-server` running alongside it.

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
[Choosing a ZIM](#choosing-a-zim) covers the other ones and the mistakes they save you.

Chat mode additionally needs a running `llama-server` ([llama.cpp](https://github.com/ggml-org/llama.cpp))
with a model whose chat template supports tool calls, started with `--jinja` so it uses that
template. Qwen2.5-Instruct GGUF builds ship one that works:

```bash
llama-server --jinja -m qwen2.5-instruct.gguf --port 8081
```

## Local Docker stack

`compose.yaml` runs the whole diagram above on a development machine: `kiwix-serve`, `llama-server`
and `kiwix-agent chat`, each in its own container, reachable by service name. It replaces the two
prerequisites above when the Pi isn't at hand. Both images are multi-arch, so an arm64 host runs the
stack without emulation.

```bash
mkdir -p zim && curl -L --output-dir zim -O \
  https://download.kiwix.org/zim/wikipedia/wikipedia_en_climate-change_mini_2026-07.zim
docker compose up -d --build
docker compose logs -f llama   # the first start pulls ~400 MB of weights
```

`agent` waits for both other services to report healthy, and llama only does once the weights are
resident, so a first start leaves the chat page down for minutes rather than seconds.

Then open `http://localhost:9000`. `zim/` is mounted read-only: the host writes the archives and the
container only reads them, which is also the only arrangement that works, since the image runs as uid
10001 and cannot write to a bind mount owned by the host user. `ZIM_FILE` picks which archive in
`zim/` to serve, and defaults to that mini Wikipedia. [Choosing a ZIM](#choosing-a-zim) is the section
to read before wondering why an answer came back empty.

The three containers are capped to the 512 MB of a Pi Zero 2W, 400 for the model and 64 and 48 for
the rest. A `.env` file next to `compose.yaml` overrides any of it:

| Variable | Default | Sets |
| --- | --- | --- |
| `ZIM_FILE` | `wikipedia_en_climate-change_mini_2026-07.zim` | archives kiwix-serve opens |
| `LLAMA_MEM` | `400m` | memory cap on llama-server |
| `KIWIX_MEM` | `64m` | memory cap on kiwix-serve |
| `AGENT_MEM` | `48m` | memory cap on kiwix-agent |
| `LLAMA_CPUS` | `4` | CPU quota for llama-server, matching the Pi |
| `LLAMA_THREADS` | `4` | threads llama-server generates on |
| `LLAMA_CTX` | `2048` | context window |
| `LLAMA_MODEL` | `Qwen/Qwen2.5-0.5B-Instruct-GGUF:Q4_K_M` | model pulled from Hugging Face |
| `AGENT_BIND` | `127.0.0.1` | address the chat page is published on |
| `KIWIX_CONTEXT_CHARS` | `6000` | character budget, see [Chat mode](#chat-mode) |
| `KIWIX_MAX_TOOL_ROUNDS` | `4` | tool rounds one question may take |
| `KIWIX_MAX_ARTICLE_CHARS` | `2000` | size of one article slice |

`--timeout-secs`, `--max-concurrent` and `--max-queued` have no variable of their own, so they keep
their defaults in the container whatever `.env` says.

MCP stdio mode runs from the same image:

```bash
docker compose run --rm -T agent mcp
```

`RUST_LOG` passes through to the container, so `RUST_LOG=debug docker compose up -d agent` followed by
`docker compose logs -f agent` shows one line per outgoing call and makes the tool rounds of a chat
turn countable. Only `debug` and `trace` turn it on.

A container on macOS has no access to Metal, so llama.cpp falls back to CPU, and the figures under
[Footprint](#footprint) are not measurable across a Linux VM. The memory caps have a subtler limit:
they say what fits without saying what missing costs. Qwen2.5-0.5B-Instruct at Q4_K_M is a 469 MB file
in a 400 MB cgroup, so it spends the whole run against its ceiling, 109,067 hits against the limit and
six million file refaults, yet it is never OOM-killed and still answers at 16 tokens per second. The
host absorbs those misses in a cache the Pi does not have behind its SD card. Raise `LLAMA_MEM` if the
ceiling gets in the way of a session.

The chat page still has no login. `AGENT_BIND=0.0.0.0` publishes it on the LAN to test from a phone,
under the same caveat as `--listen` below.

## Choosing a ZIM

The archive decides what the agent can answer, so it is the first thing to check when a reply comes
back empty. The default is a selection, not an encyclopedia: 20,144 climate change articles in
English. Ask who invented electricity and nothing comes back, because no article on Tesla is in
there. Counted against the running default:

| Search pattern | Hits |
| --- | --- |
| `electricity` | 3 |
| `electricity generation` | 3 |
| `électricité` | 1, and it is "G8 Climate Change Roundtable" |
| `Nikola Tesla` | 0 |
| `qui a inventé l'électricité` | 0 |

Two traps hide in that table. Kiwix indexes full text in the language of the archive, so a French
question finds nothing in an English one even on a subject it covers well. The system prompt asks the
model to answer in the language of the question and says nothing about which language to search in,
so a small model will query in the wrong one and read the empty result as an answer. And a subject
the corpus never heard of returns zero rather than something approximate, which is the intended
behaviour for an offline library but reads like a broken agent.

The variant suffix matters as much as the subject. `mini` keeps only the lead section of each
article: the sample above is 1,911 characters of text, and chat mode truncates `get_article` at
2,000, so a whole `mini` article fits in one page and the model never sees a body. `nopic` carries
the full text without images, `maxi` adds the images.

Before blaming the tool loop, ask the archive directly:

```bash
curl -s 'http://localhost:8080/search?pattern=electricity&format=xml&pageLength=3'
```

Sizes below are from the 2026 dumps listed at <https://download.kiwix.org/zim/wikipedia/>, where the
dates move on:

| Archive | Size | Contents |
| --- | --- | --- |
| `wikipedia_en_climate-change_mini_2026-07.zim` | 12 MB | the default, lead sections only |
| `wikipedia_en_climate-change_maxi_2026-07.zim` | 207 MB | same selection, full articles and images |
| `wikipedia_en_simple_all_mini_2026-05.zim` | 447 MB | all of Simple English Wikipedia, lead sections |
| `wikipedia_en_simple_all_nopic_2026-05.zim` | 937 MB | all of Simple English Wikipedia, full text |
| `wikipedia_en_all_mini_2026-06.zim` | 12 GB | all of English Wikipedia, lead sections |
| `wikipedia_en_all_nopic_2026-06.zim` | 49 GB | all of English Wikipedia, full text |
| `wikipedia_en_all_maxi_2026-02.zim` | 115 GB | all of English Wikipedia with images |

Simple English is the useful middle ground: a general encyclopedia that does answer who invented
electricity, under a gigabyte, in prose short enough for a small model to summarise.

Installing another one is a download and a restart:

```bash
curl -L --output-dir zim -O \
  https://download.kiwix.org/zim/wikipedia/wikipedia_en_simple_all_nopic_2026-05.zim
ZIM_FILE=wikipedia_en_simple_all_nopic_2026-05.zim docker compose up -d kiwix
```

`ZIM_FILE` holds a filename, not a path, because `zim/` is mounted at `/data` and that is the
container's working directory. Write the line in `.env` to make it the default of every `up`.

Whitespace splits `ZIM_FILE`, so one server can carry several archives:

```bash
ZIM_FILE="wikipedia_en_climate-change_maxi_2026-07.zim wikipedia_en_simple_all_nopic_2026-05.zim" \
  docker compose up -d kiwix
```

`list_books` then returns both, and the model narrows a search with `book`. One caveat: the book name
comes from inside the archive rather than from the filename, so two dumps of the same corpus both
answer to `wikipedia_en_climate-change` and `book` cannot tell them apart. Keep one date per corpus.

Archive size is not memory. kiwix-serve maps the file instead of loading it, and sits at 15 MB of its
64 MB cap while serving the 12 MB default. A large archive should mean more page cache churn under
`KIWIX_MEM` rather than a larger resident set, though nothing here measured that. Disk is the real
cost, which is why `zim/` is git-ignored.

## Chat mode

`kiwix-agent chat` serves one HTML page. A browser posts a question and reads back the
answer as it's generated:

```mermaid
flowchart TD
    browser["Browser"] -->|"POST /chat"| check{"JSON, size, shape"}
    check -->|no| reject["415 / 413 / 400"]
    check -->|yes| gate{"Free slot?"}
    gate -->|"queue full"| full["error event"]
    gate -->|waiting| queued["queued event, then a slot"]
    queued --> history
    gate -->|yes| history["Session history, within budget"]
    history --> post["POST /v1/chat/completions<br/>3 tool schemas, stream"]
    post --> branch{"Model returns"}
    branch -->|"text only"| tokens["token events"]
    tokens --> done["done event"]
    branch -->|"tool calls"| guard{"Rounds left?"}
    guard -->|no| cut["'try a narrower question', then done"]
    guard -->|yes| run["tool event, then dispatch in-process"]
    run --> post
```

```bash
kiwix-agent chat                             # serves on 0.0.0.0:9000
kiwix-agent chat --listen 127.0.0.1:9000     # local-only
```

| Flag | Environment variable | Default |
| --- | --- | --- |
| `--llama-url` | `LLAMA_URL` | `http://localhost:8081` |
| `--listen` | `KIWIX_LISTEN` | `0.0.0.0:9000` |
| `--context-chars` | `KIWIX_CONTEXT_CHARS` | `6000` |
| `--max-tool-rounds` | `KIWIX_MAX_TOOL_ROUNDS` | `4` |
| `--max-concurrent` | `KIWIX_MAX_CONCURRENT` | `1` |
| `--max-queued` | `KIWIX_MAX_QUEUED` | `4` |

It also takes `--kiwix-url`, `--timeout-secs` and `--max-article-chars`, covered under
[MCP stdio mode](#mcp-stdio-mode) below; only the article cap's default changes, from `10000` to
`2000`, so one article slice doesn't eat a small model's whole context.

`--listen` defaults to `0.0.0.0:9000`, and the page has no login and no API key: anyone who can
reach that address can ask it questions. That's fine on a home LAN behind a router; pass
`--listen 127.0.0.1:9000` if you want it reachable only from the device itself.

A browser posts `{"session", "message"}` to `/chat` as `application/json` and reads back
`text/event-stream` events: `{"queued": N}` while waiting for a free slot, `{"tool": name,
"arguments": "..."}` when the model calls a tool, where `arguments` is the raw JSON string it
produced, `{"token": "..."}` per generated token, then `{"done": true}` or `{"error": "..."}`. The
JSON content type is required rather than sniffed, which is what keeps another origin's page from
posting here without a preflight this server never answers: a request without it gets a 415, an
oversized body a 413, and a body that isn't that pair of fields a 400. A question may claim a
quarter of `--context-chars`, between 512 bytes and 8 KB.

Each browser keeps its own conversation, up to 8 of them at a time on the server, and the page
replays its last 40 turns from `localStorage`, because the server remembers a conversation across a
reload and the reader should see what the model still answers from. `--context-chars` bounds
everything sent to llama-server, so the system prompt and the tool schemas come out of it first and
the turns share what is left: oldest tool results dropped first, then oldest turns. An exchange that
fails or whose browser disappears is rolled back rather than left as a question with no answer. A
question needing more than `--max-tool-rounds` rounds is cut off with a "try a narrower question"
message instead of looping forever, and one arriving past `--max-queued` already waiting for a free
slot among `--max-concurrent` is turned away with an `error` event rather than queued indefinitely.

`--timeout-secs` sizes Kiwix requests. Generation is bounded by silence instead — five minutes
without a token, or `--timeout-secs` if that is longer — because a total deadline would cut off a
slow but healthy answer part-written.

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

Logs go to stderr, stdout carries the JSON-RPC stream. `RUST_LOG=debug` or `RUST_LOG=trace` prints
every outgoing Kiwix URL; anything else is off.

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

## How it talks to Kiwix

Search reads `/search?...&format=xml` as the OpenSearch feed it is, rather than scraping the HTML
viewer page. The catalogue comes from `/catalog/v2/entries` as OPDS Atom, which is what carries
each book's usable `Name`. It is cached for a minute: the feed only changes when kiwix-serve
restarts with other ZIMs, and without the cache the recovery text after a refused all-books
search would re-download megabytes of XML. The plain `/catalog` endpoint does not exist, and the
UUID it would be tempting to use is rejected by `books.name`. Articles come from the public
`/raw/<book>/content/<path>`, falling back to the private `/content/<book>/<path>` on a 404 because
a book root has no `/raw` form, and are rendered through an html5ever DOM.

## Footprint

The Pi Zero 2W has 512 MB of RAM and boots off an SD card, so the build is tuned for size and idle
memory rather than throughput:

- `opt-level = "s"` with fat LTO, one codegen unit, `panic = "abort"` and symbols stripped.
  html5ever alone is built `-O3`: it parses every article, and the exception costs 16 KB of
  binary.
- A current-thread tokio runtime, in both modes. Stdio serves a single MCP client, and a chat turn
  spends its time waiting on llama-server rather than on a core, so a worker pool sized to the core
  count would only cost thread stacks.
- reqwest without TLS, HTTP/2 or charset decoding, which keeps rustls and its bundled crypto
  library out of the tree. Bodies are streamed and decoded as UTF-8, which is all kiwix-serve emits.
- The binary parses its own arguments and writes its own log lines instead of pulling in clap and
  tracing-subscriber.

Measured on an arm64 macOS development machine, not the Pi itself, since target triple, libc and
linker differences make cross-platform figures unreliable:

- **Release binary: 2,640,656 bytes**, adding chat mode on top of an already-optimized ~2.4 MB
  stdio-only build.
- **Idle RSS: 2,768 KB** in chat mode, steady from 3 to 30 seconds after start. It rises to
  2,944 KB after serving one page request.

## Tests

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`tests/fixtures/` holds payloads captured verbatim from a live Kiwix instance: an OpenSearch feed,
an OPDS feed, a rejection body, and two ZIM articles with very different markup. `tests/integration.rs`
replays those through a `wiremock` stub and matches on the query parameters, so a regression in the
request shape fails the build instead of showing up as empty results at runtime. `tests/chat.rs`
stubs llama-server the same way, and `tests/web.rs` drives the routes, the queue and the sessions.

## License

MIT.
