# syntax=docker/dockerfile:1

FROM rust:1.100.1-slim-trixie AS build
WORKDIR /src
COPY . .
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
