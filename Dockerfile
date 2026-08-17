# syntax=docker/dockerfile:1

FROM rust:1.88-slim AS sources
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src

FROM sources AS build-mcp
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --no-default-features \
    && cp target/release/kiwix-agent /kiwix-agent

FROM sources AS build-chat
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked \
    && cp target/release/kiwix-agent /kiwix-agent

FROM debian:trixie-slim AS runtime
RUN useradd --system --no-create-home --uid 10001 agent
USER agent
ENTRYPOINT ["/usr/local/bin/kiwix-agent"]

FROM runtime AS mcp
COPY --from=build-mcp /kiwix-agent /usr/local/bin/kiwix-agent
CMD ["mcp"]

FROM runtime AS chat
COPY --from=build-chat /kiwix-agent /usr/local/bin/kiwix-agent
EXPOSE 9000
CMD ["chat"]
