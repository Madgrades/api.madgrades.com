# syntax=docker/dockerfile:1

FROM rust:1.100.1-slim-trixie AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked \
    && cp target/release/madgrades-api /madgrades-api

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /madgrades-api /usr/local/bin/madgrades-api
ENV MADGRADES_ADDR=0.0.0.0:8080
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/madgrades-api"]
