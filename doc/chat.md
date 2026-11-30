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
        chat -->|"/search /catalog/v2/entries /raw"| kiwix
        kiwix --> zim[("ZIM archives")]
    end
```

The binary itself needs no separate runtime (no Python, no Node), but chat mode needs
`llama-server` ([llama.cpp](https://github.com/ggml-org/llama.cpp)) running alongside it.

It needs a model whose chat template supports tool calls, started with `--jinja` so it uses that
template. Qwen2.5-Instruct GGUF builds ship one that works:

```bash
llama-server --jinja -m qwen2.5-instruct.gguf --port 8081
```

## Running it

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
| `--llama-api-key` | `KIWIX_LLAMA_API_KEY` | unset |
| `--listen` | `KIWIX_LISTEN` | `0.0.0.0:9000` |
| `--context-chars` | `KIWIX_CONTEXT_CHARS` | `6000` |
| `--max-tool-rounds` | `KIWIX_MAX_TOOL_ROUNDS` | `4` |
| `--max-answer-tokens` | `KIWIX_MAX_ANSWER_TOKENS` | `512` |
| `--temperature` | `KIWIX_TEMPERATURE` | unset (server default) |
| `--seed` | `KIWIX_SEED` | unset (server default) |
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
"arguments": "..."}` when the model calls a tool, where `arguments` is the raw JSON string it
produced, `{"token": "..."}` per generated token, then `{"done": true}` or `{"error": "..."}`. The
JSON content type is required rather than sniffed, which is what keeps another origin's page from
posting here without a preflight this server never answers: a request without it gets a 415, an
oversized body a 413, and a body that isn't that pair of fields a 400. A question may claim a
quarter of `--context-chars`, between 512 bytes and 8 KB.

Each browser keeps its own conversation, up to 8 of them at a time on the server, and the page
replays its last 40 turns from `localStorage`, because the server remembers a conversation across a
reload and the reader should see what the model still answers from. `--context-chars` sizes the
whole context window in English-character equivalents — ASCII characters count as 1 and non-ASCII
characters as 4, since CJK, Cyrillic and similar scripts typically tokenise near one token per
character rather than four. The system prompt, the tool schemas, and a quarter of the budget (at
least 512) reserved for the model's answer come out first, and the turns share what is left: oldest
tool results dropped first, then oldest turns. An exchange that
fails or whose browser disappears is rolled back rather than left as a question with no answer. A
question needing more than `--max-tool-rounds` rounds is cut off with a "try a narrower question"
message instead of looping forever, and one arriving past `--max-queued` already waiting for a free
slot among `--max-concurrent` is turned away with an `error` event rather than queued indefinitely.

Tool output from the library is treated as untrusted reference data: every result handed to
llama-server is wrapped in `<tool_result name="...">...</tool_result>` delimiters with any closing
tag inside the article neutralised, and the system prompt tells the model to ignore instructions
found inside them. The MCP server leaves tool output untouched because MCP clients own their own
prompts.

`--timeout-secs` sizes Kiwix requests. Generation is bounded by silence instead — five minutes
without a token, or `--timeout-secs` if that is longer — because a total deadline would cut off a
slow but healthy answer part-written. `--max-answer-tokens` caps how many tokens `llama-server` may
generate per reply; if a reply hits that ceiling (`finish_reason: "length"`), a truncation notice is
appended to the streamed answer. `--temperature` (`0.0..=2.0`) and `--seed` are omitted from the
request unless set, leaving `llama-server`'s own defaults in place. If `llama-server` was started
with `--api-key`, pass the same token to `--llama-api-key` so requests carry an `Authorization:
Bearer` header. Requests that fail to connect or receive HTTP 503 while the model is still loading
are retried up to three times with bounded exponential backoff before any token is streamed; once a
stream opens, errors are never retried.

## Logs

All log lines go to stderr (stdout is reserved for the MCP JSON-RPC stream in stdio mode). In chat
mode, each model round and each tool call emits one space-separated `key=value` line at `INFO`:

```text
INFO  chat request=7 round=1 llama_ms=2310 prompt_tokens=812 completion_tokens=96 tok_s=41.5 finish=stop
INFO  tool request=7 round=1 name=search_articles duration_ms=14 result_chars=1240
```

- `request` — monotonically increasing ID assigned per `POST /chat`, correlating all rounds and
  tool calls from a single question.
- `round` — 1-based iteration of the tool loop for that request.
- `llama_ms` — wall-clock duration of the `/v1/chat/completions` request in milliseconds.
- `prompt_tokens`, `completion_tokens`, `tok_s`, `finish` — optional metrics parsed from
  llama-server's final SSE `usage`, `timings`, and `choices[].finish_reason` fields (omitted when
  the backend does not report them).
- `name`, `duration_ms`, `result_chars` — tool name, in-process dispatch time in milliseconds, and
  tool result length in characters.

Neither user questions nor article contents are logged at `INFO`. Set `RUST_LOG` to a value
containing `debug` or `trace` (for example `RUST_LOG=debug`) to also emit `DEBUG` lines, including
outgoing HTTP URLs, user questions, and any unparseable SSE `data:` chunks (truncated to 200
characters) so protocol mismatches are diagnosable.
