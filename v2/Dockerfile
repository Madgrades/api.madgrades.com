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
ENV MADGRADES_ADDR=0.0.0.0:8080
ENV MADGRADES_API_DB=/data/api.sqlite
ENV MADGRADES_DATA_DIR=/data
VOLUME /data
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/madgrades-api"]
