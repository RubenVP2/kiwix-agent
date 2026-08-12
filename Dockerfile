# syntax=docker/dockerfile:1

FROM rust:1.88-slim AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked \
    && cp target/release/kiwix-agent /kiwix-agent

FROM debian:trixie-slim
RUN useradd --system --no-create-home --uid 10001 agent
COPY --from=build /kiwix-agent /usr/local/bin/kiwix-agent
USER agent
EXPOSE 9000
ENTRYPOINT ["/usr/local/bin/kiwix-agent"]
CMD ["chat"]
