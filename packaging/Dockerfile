FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.* ./
COPY core core
COPY worker/Cargo.toml worker/
COPY worker/src worker/src
COPY examples examples
COPY src src
RUN cargo build --release --locked --bin ic
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/ic /usr/local/bin/ic
USER 65532:65532
WORKDIR /data
ENTRYPOINT ["ic"]
CMD ["serve"]
