# Chat mode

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
        chat -->|"/search /catalog /raw"| kiwix
        kiwix --> zim[("ZIM archives")]
    end
```

The binary itself needs no separate runtime (no Python, no Node), but chat mode needs
`llama-server` running alongside it.

Chat mode additionally needs a running `llama-server` ([llama.cpp](https://github.com/ggml-org/llama.cpp))
with a model whose chat template supports tool calls, started with `--jinja` so it uses that
template. Qwen2.5-Instruct GGUF builds ship one that works:

```bash
llama-server --jinja -m qwen2.5-instruct.gguf --port 8081
```

`kiwix-agent chat` serves one HTML page. A browser posts a question and reads back the
answer as it's generated:

```mermaid
flowchart TD
    q["Question"] --> post["POST /v1/chat/completions<br/>3 tool schemas, stream"]
    post --> branch{"Model returns"}
    branch -->|text| stream["Stream tokens to the browser"]
    stream --> done["Done"]
    branch -->|tool call| guard{"Round ceiling reached?"}
    guard -->|yes| cut["Stop, return what we have"]
    guard -->|no| run["Call the tool in-process"]
    run --> feed["Append the result, within budget"]
    feed --> post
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
[the stdio mode](mcp.md); only the article cap's default changes, from `10000` to
`2000`, so one article slice doesn't eat a small model's whole context.

`--listen` defaults to `0.0.0.0:9000`, and the page has no login and no API key: anyone who can
reach that address can ask it questions. That's fine on a home LAN behind a router; pass
`--listen 127.0.0.1:9000` if you want it reachable only from the device itself.

A browser posts `{"session", "message"}` to `/chat` as `application/json` and reads back
`text/event-stream` events: `{"queued": N}` while waiting for a free slot, `{"tool": name,
"arguments": ...}` when the model calls a tool, `{"token": "..."}` per generated token, then
`{"done": true}` or `{"error": "..."}`. The JSON content type is required rather than sniffed,
which is what keeps another origin's page from posting here without a preflight this server never
answers. One question may claim a quarter of `--context-chars`, between 512 bytes and 8 KB.

Each browser keeps its own conversation (up to 8 at a time). `--context-chars` bounds everything
sent to llama-server, so the system prompt and the tool schemas come out of it first and the turns
share what is left: oldest tool results dropped first, then oldest turns. An exchange that fails
or whose browser disappears is rolled back rather than left as a question with no answer. A
question needing more than `--max-tool-rounds` rounds is cut off with a "try a narrower question"
message instead of looping forever, and one past `--max-queued` already waiting for a free slot
among `--max-concurrent` is refused outright rather than queued indefinitely.

`--timeout-secs` sizes Kiwix requests. Generation is bounded by silence instead — five minutes
without a token, or `--timeout-secs` if that is longer — because a total deadline would cut off a
slow but healthy answer part-written.
