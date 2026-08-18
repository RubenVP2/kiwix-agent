# MCP stdio mode

The original mode: JSON-RPC over stdio for any MCP client, one process per client, no networking
involved.

```bash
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

The subcommand is required: `kiwix-agent` with no arguments prints help instead of starting a mode.

## Build variants

```bash
cargo build --release                          # both modes
cargo build --release --no-default-features    # MCP alone
```

The light build leaves out `src/web/` and `src/chat/`, the embedded chat page, and the server half
of hyper. It does not thin the dependency tree: reqwest already pulls hyper, hyper-util, bytes,
http-body-util and futures-util regardless. What it removes is all HTTP server code and any
listening socket path, which on an offline device is worth more than the bytes.

`kiwix-agent chat` on a light build says so rather than pretending:

```
error: this build has no chat mode; rebuild with `cargo build --release --features chat`
```

`--help` on a light build lists only the `mcp` command.
