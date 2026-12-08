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
ENTRYPOINT ["/usr/local/bin/madgrades-api"]
