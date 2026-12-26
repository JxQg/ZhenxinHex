FROM rust:1-slim-bookworm AS builder
RUN apt-get update && apt-get install -y --no-install-recommends build-essential ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml ./
COPY crates/zhenxin-core/ crates/zhenxin-core/
COPY crates/zhenxin-server/ crates/zhenxin-server/
# Keep the server build independent of desktop dependencies and native UI toolchains.
RUN sed -i -E '/^[[:space:]]*"crates\/zhenxin-(app|lcu)",/d; /^zhenxin-lcu[[:space:]]*=/d' Cargo.toml && cargo build --release -p zhenxin-server --bins

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends curl ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home zhenxin && install -d -o zhenxin -g zhenxin /data
COPY --from=builder /src/target/release/zhenxin-server /usr/local/bin/zhenxin-server
COPY --from=builder /src/target/release/rating-audit /usr/local/bin/rating-audit
USER zhenxin
EXPOSE 8787
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 CMD curl -fsS http://127.0.0.1:8787/api/health || exit 1
ENTRYPOINT ["/usr/local/bin/zhenxin-server"]
