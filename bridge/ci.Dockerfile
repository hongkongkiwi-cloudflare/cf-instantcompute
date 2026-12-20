FROM ic-runner:local
USER root
ARG TARGETARCH
RUN set -eu; case "$TARGETARCH" in \
    amd64) arch=x64; gl=b6136a264e6576c6ac9df727d1922d39988e85e6163f39009d8bc529d64e8aa1; az=d7a8f9cc0241dbd2d1b26b7ee225ca518fd07e62176aa04668ef1a90a9e41188 ;; \
    arm64) arch=arm64; gl=496934e52fe0e86cd8b53e4bbcf69635f711f7a9f7f4e55b4257e5612ff13153; az=aafb00197384cfb9923e8c969205991d3a5b88d84b3be39257ebe8e5e89b47a8 ;; \
    *) exit 1 ;; esac; \
    curl --retry 3 -fsSL "https://gitlab-runner-downloads.s3.amazonaws.com/v19.7.0/binaries/gitlab-runner-linux-$TARGETARCH" -o /usr/local/bin/gitlab-runner; \
    echo "$gl  /usr/local/bin/gitlab-runner" | sha256sum -c -; chmod 755 /usr/local/bin/gitlab-runner; \
    curl --retry 3 -fsSL "https://download.agent.dev.azure.com/agent/5.282.0/vsts-agent-linux-$arch-5.282.0.tar.gz" -o /tmp/azp.tgz; \
    echo "$az  /tmp/azp.tgz" | sha256sum -c -; mkdir /opt/azp; tar -xzf /tmp/azp.tgz -C /opt/azp; \
    rm /tmp/azp.tgz; chown -R ubuntu:ubuntu /opt/azp
USER ubuntu
RUN gitlab-runner --version && cd /opt/azp && ./bin/Agent.Listener --version
