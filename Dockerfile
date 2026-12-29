# Multi-stage Dockerfile for standalone hostable InstantCompute (`ic server`)
# Supports SQLite (default), PostgreSQL (`IC_STORAGE_URL=postgres://...`),
# Redis (`IC_STORAGE_URL=redis://...`), JSON file, or in-memory backends.
FROM rust:1.86-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY core ./core
COPY worker ./worker
COPY src ./src
RUN cargo build --locked --release --bin ic

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    sqlite3 \
    postgresql-client \
    curl \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /src/target/release/ic /usr/local/bin/ic
RUN mkdir -p /data
ENV IC_BIND=0.0.0.0:8787 \
    IC_STORAGE_URL=sqlite:///data/ic.db
EXPOSE 8787
HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8787/health || exit 1
ENTRYPOINT ["ic", "server"]
