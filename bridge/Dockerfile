FROM docker.io/library/rust:1-slim-bookworm AS rust-tools
FROM docker.io/library/ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates curl git jq build-essential libicu74 libssl3t64 libkrb5-3 zlib1g util-linux && rm -rf /var/lib/apt/lists/*
ARG IC_PROFILE=general
RUN case "$IC_PROFILE" in general|rust) exit 0 ;; python) extras="python3 python3-venv python3-pip" ;; node) extras="nodejs npm" ;; android) extras="openjdk-17-jdk-headless adb" ;; agent) extras="python3 python3-venv nodejs npm ripgrep" ;; *) exit 1 ;; esac && apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends $extras && rm -rf /var/lib/apt/lists/*
WORKDIR /opt/actions-runner
ARG TARGETARCH
RUN case "$TARGETARCH" in amd64) arch=x64; sha=54f810059f43463d2caf9d57fec2fc04fab8f57fd207c6d77be57ff7f07ba11f ;; arm64) arch=arm64; sha=e281e58381a03c67a5f4387b0323ac57c879e24872a46e14570b1ef0690f49d0 ;; *) exit 1 ;; esac && curl -fsSL https://github.com/actions/runner/releases/download/v2.339.1/actions-runner-linux-${arch}-2.339.1.tar.gz -o runner.tgz && \
    echo "$sha  runner.tgz" | sha256sum -c - && \
    tar xzf runner.tgz && rm runner.tgz && chown -R ubuntu:ubuntu /opt/actions-runner
COPY --from=rust-tools /usr/local/rustup /usr/local/rustup
COPY --from=rust-tools /usr/local/cargo/bin /usr/local/cargo/bin
ENV PATH="/usr/local/cargo/bin:${PATH}" RUSTUP_HOME=/usr/local/rustup
USER ubuntu
RUN cargo --version
RUN ./bin/Runner.Listener --version
