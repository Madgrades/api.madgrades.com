# Madgrades API v2

The next version of the [Madgrades](https://madgrades.com) API, a Rust server that serves UW–Madison course and grade data over gRPC.

## Background

The API is defined in Protocol Buffers following Google's [API Improvement Proposals](https://aip.dev), and served with [gRPC](https://grpc.io), and [gRPC-Web](https://github.com/grpc/grpc-web) for browsers, on one port with its docs and the pages where people get API tokens. The server supports gRPC reflection, so [`buf curl`](https://buf.build/docs/reference/cli/buf/curl/) and `grpcurl` can call it without the `.proto` files. The server reads the course data from [madgrades-course-db](https://github.com/Madgrades/madgrades-course-db)'s releases. The [design](docs/design.md) describes where it's headed.

The server is early: it reports which version of the data it serves and documents the API at `/docs`, and its other methods return `UNIMPLEMENTED` for now.

## Install

The server builds into a Docker image from this folder:

```sh
docker build -t madgrades-api .
```

## Usage

Run the image, with the data's version in `MADGRADES_DATA_VERSION`:

```sh
docker run -p 8080:8080 -e MADGRADES_DATA_VERSION=v2026.1 madgrades-api
```

Then ask it for the version, with gRPC over HTTP/2 without TLS:

```sh
buf curl --protocol grpc --http2-prior-knowledge \
  http://localhost:8080/madgrades.v2.VersionService/GetVersion
```

```json
{
  "name": "version",
  "dataVersion": "v2026.1"
}
```

Or with `grpcurl`, which also lists the services:

```sh
grpcurl -plaintext localhost:8080 list
grpcurl -plaintext localhost:8080 madgrades.v2.VersionService/GetVersion
```

The other services need an API token, sent as `authorization: Bearer <token>` metadata. The API's docs, at `/docs`, have a `buf curl` example for each method.

The server listens on the address in `MADGRADES_ADDR`, `0.0.0.0:8080` by default, and logs at the level in `RUST_LOG`, `info` by default.

## Contributing

Issues and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) to run, test and change the server.

## License

[MIT](../LICENSE)
