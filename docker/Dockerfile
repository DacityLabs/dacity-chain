FROM rust:1-bookworm AS builder
WORKDIR /usr/src/dacity-chain
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked --bin dacity-node --bin dacity-relayer

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /var/lib/dacity dacity \
    && mkdir -p /data \
    && chown -R dacity:dacity /data

COPY --from=builder /usr/src/dacity-chain/target/release/dacity-node /usr/local/bin/dacity-node
COPY --from=builder /usr/src/dacity-chain/target/release/dacity-relayer /usr/local/bin/dacity-relayer

USER dacity
EXPOSE 9650 9651
HEALTHCHECK --interval=15s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:9650/health || exit 1

ENTRYPOINT ["dacity-node"]

