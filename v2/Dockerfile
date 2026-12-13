# syntax=docker/dockerfile:1

FROM rust:1.100.1-slim-trixie AS build
# build.rs builds the descriptor set with buf, pinned to build.rs's
# BUF_VERSION and checked against its release's sha256.txt.
ARG BUF_VERSION=1.76.0
ARG TARGETARCH
ADD https://github.com/bufbuild/buf/releases/download/v${BUF_VERSION}/sha256.txt /tmp/buf-sha256.txt
RUN set -eu; \
    case "$TARGETARCH" in \
      arm64) asset=buf-Linux-aarch64 ;; \
      *) asset=buf-Linux-x86_64 ;; \
    esac; \
    apt-get update; apt-get install -y --no-install-recommends curl ca-certificates; \
    rm -rf /var/lib/apt/lists/*; \
    curl -fsSL -o "/tmp/$asset" "https://github.com/bufbuild/buf/releases/download/v${BUF_VERSION}/$asset"; \
    (cd /tmp && grep " $asset\$" buf-sha256.txt | sha256sum -c -); \
    install -m 0755 "/tmp/$asset" /usr/local/bin/buf
WORKDIR /src
COPY . .
# The git commit GetVersion reports as `build_revision`; the v2 workflow sets
# it, and any other build leaves it empty. The server reads it at compile
# time, and cargo rebuilds when it changes.
ARG MADGRADES_BUILD_REVISION=""
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked \
    && cp target/release/madgrades-api /madgrades-api \
    && mkdir /data

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /madgrades-api /usr/local/bin/madgrades-api
COPY --from=build --chown=nonroot:nonroot /data /data
COPY config/docker.textproto /etc/madgrades/config.textproto
ENV MADGRADES_CONFIG=/etc/madgrades/config.textproto
VOLUME /data
EXPOSE 8080
USER nonroot
# Healthy once the server has course data (`GET /healthz`). Deploys wait for
# it before they stop the old container. The image has no shell or curl, so
# the binary asks itself. A start interval of 1s makes a restart, which opens
# the release on disk at once, healthy within a second or two.
HEALTHCHECK --interval=10s --timeout=6s --start-period=15m --start-interval=1s --retries=3 \
    CMD ["/usr/local/bin/madgrades-api", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/madgrades-api"]
