# Docker

`compose.yaml` runs the whole stack on a development machine: `kiwix-serve`, `llama-server`
and `kiwix-agent chat`, each in its own container, reachable by service name. It replaces a local
`kiwix-serve` and `llama-server` when the Pi isn't at hand. The `kiwix-serve` and `llama.cpp`
images are both multi-arch, so an arm64 host runs the stack without emulation.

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
`zim/` to serve, and defaults to that mini Wikipedia. [Choosing a ZIM](zim.md) is the section
to read before wondering why an answer came back empty.

The three containers that make up the default stack (everything `docker compose up -d` starts,
`mcp` excluded) are capped to the 512 MB of a Pi Zero 2W, 400 for the model and 64 and 48 for the
rest. A `.env` file next to `compose.yaml` overrides any of it:

| Variable | Default | Sets |
| --- | --- | --- |
| `ZIM_FILE` | `wikipedia_en_climate-change_mini_2026-07.zim` | archive in `zim/` to serve |
| `LLAMA_MEM` | `400m` | memory cap on llama-server |
| `KIWIX_MEM` | `64m` | memory cap on kiwix-serve |
| `AGENT_MEM` | `48m` | memory cap on both `agent` and `mcp` |
| `LLAMA_CPUS` | `4` | CPU quota for llama-server, matching the Pi |
| `LLAMA_CTX` | `2048` | context window |
| `LLAMA_THREADS` | `4` | threads llama-server uses |
| `LLAMA_MODEL` | `Qwen/Qwen2.5-0.5B-Instruct-GGUF:Q4_K_M` | model pulled from Hugging Face |
| `AGENT_BIND` | `127.0.0.1` | address the chat page is published on |
| `KIWIX_CONTEXT_CHARS` | `6000` | character budget, see [Chat mode](chat.md) |
| `KIWIX_MAX_TOOL_ROUNDS` | `4` | tool rounds one question may take |
| `KIWIX_MAX_ARTICLE_CHARS` | `10000` for `mcp`, `2000` for the chat agent | longest article slice a tool returns; setting it in `.env` moves both defaults together, not just one |
| `KIWIX_MAX_ANSWER_TOKENS` | `512` | maximum tokens `llama-server` may generate per reply |
| `KIWIX_TEMPERATURE` | unset | sampling temperature (`0.0..=2.0`); server default when unset |
| `KIWIX_SEED` | unset | sampling seed; server default when unset |
| `KIWIX_LLAMA_API_KEY` | unset | bearer token sent to `llama-server` when it runs with `--api-key` |

`--timeout-secs`, `--max-concurrent` and `--max-queued` have no variable of their own, so they keep
their defaults in the container whatever `.env` says.

`RUST_LOG` passes through to the container, so `RUST_LOG=debug docker compose up -d agent` followed by
`docker compose logs -f agent` shows one line per outgoing call and makes the tool rounds of a chat
turn countable. Only `debug` and `trace` turn it on. `mcp` reads the same variable, but its stderr
goes to the attached MCP client rather than to `docker compose logs`.

A container on macOS has no access to Metal, so llama.cpp falls back to CPU, and the figures under
[Footprint](internals.md#footprint) are not measurable across a Linux VM. The memory caps have a subtler limit:
they say what fits without saying what missing costs. Qwen2.5-0.5B-Instruct at Q4_K_M is a 469 MB file
in a 400 MB cgroup, so it spends the whole run against its ceiling, 109,067 hits against the limit and
six million file refaults, yet it is never OOM-killed and still answers at 16 tokens per second. The
host absorbs those misses in a cache the Pi does not have behind its SD card. Raise `LLAMA_MEM` if the
ceiling gets in the way of a session.

The chat page still has no login. `AGENT_BIND=0.0.0.0` publishes it on the LAN to test from a phone,
under the same caveat as [`--listen`](chat.md).

## MCP without the rest of the stack

The `mcp` service is a separate image, built without the chat feature, that depends on kiwix alone:

```bash
docker compose run --rm -T mcp
```

`docker compose run` enables the profiles of the service it is given, so no `--profile` flag is
needed. Nothing else starts: llama-server has a 600-second `start_period` and a ~400 MB download on
first run, and an MCP session never calls it.

The command is what an MCP client's stdio transport attaches to, not a smoke test to run by hand:
invoked bare, with nothing on stdin, it exits 1 and prints `error: connection closed: initialize
request`, because no client ever sent an `initialize` request.

`docker compose up -d` is unaffected and still brings up kiwix, llama-server and the chat page:
`mcp` is the only service carrying a profile, so it stays out of the way.
