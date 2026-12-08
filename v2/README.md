# Madgrades API v2

The next version of the [Madgrades](https://madgrades.com) API, a Rust server that serves UW–Madison course and grade data as JSON over HTTP, gRPC and gRPC-Web.

## Background

The API is defined in Protocol Buffers following Google's [API Improvement Proposals](https://aip.dev), and served with the [Connect protocol](https://connectrpc.com/docs/protocol/), so `curl` and any HTTP client can call it with JSON, [gRPC](https://grpc.io) and [gRPC-Web](https://github.com/grpc/grpc-web), on one port with its docs and the pages where people get API tokens. The server supports gRPC reflection, so [`buf curl`](https://buf.build/docs/reference/cli/buf/curl/) and `grpcurl` can call it without the `.proto` files. The server reads the course data from [madgrades-course-db](https://github.com/Madgrades/madgrades-course-db)'s releases. The [design](docs/design.md) describes where it's headed.

It serves courses, their offerings, subjects, instructors, terms and grades, with search, from course-db's latest release, which it downloads and keeps up to date itself, and documents the API at `/docs`. Moving from v1, which is deprecated? The [migration guide](https://api.madgrades.com/docs/migrate-from-v1) maps every v1 endpoint to v2.

## Install

The server builds into a Docker image from this folder:

```sh
docker build -t madgrades-api .
```

## Usage

Run the image, with a volume for its data:

```sh
docker run -p 8080:8080 -v madgrades-data:/data madgrades-api
```

On its first start, the server downloads course-db's latest release into `/data`, and its methods return `UNAVAILABLE` until that's done. Then ask it for the data's version, the release's tag, with a `POST` of JSON:

```sh
curl -H "Content-Type: application/json" -d '{"name": "version"}' \
  http://localhost:8080/madgrades.v2.VersionService/GetVersion
```

```json
{"name":"version","dataVersion":"<the release's tag>"}
```

Or with gRPC over HTTP/2 without TLS, with `grpcurl`, which also lists the services:

```sh
grpcurl -plaintext localhost:8080 list
grpcurl -plaintext localhost:8080 madgrades.v2.VersionService/GetVersion
```

The other services need an API token, sent in an `Authorization: Bearer <token>` header. The API's docs, at `/docs`, have a `curl` example for each method.

The image's configuration, [`config/docker.textproto`](config/docker.textproto), listens on `0.0.0.0:8080` and keeps the server's files in `/data`. To change anything else, mount a textproto configuration file, such as [`config/example.textproto`](config/example.textproto), and point `MADGRADES_CONFIG` at it; secrets such as the cookie key stay in environment variables. [CONTRIBUTING.md](CONTRIBUTING.md#configuration) lists the fields and the variables. The server logs at the level in `RUST_LOG`, `info` by default.

## Contributing

Issues and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) to run, test and change the server.

## License

[MIT](../LICENSE)
