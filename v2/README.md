# Madgrades API v2

The next version of the [Madgrades](https://madgrades.com) API, a Rust server that serves UW–Madison course and grade data as JSON.

## Background

The API is defined in Protocol Buffers following Google's [API Improvement Proposals](https://aip.dev), and served as JSON over HTTP, so it works with browsers, `curl` and caches like any other JSON API. The server reads the course data from [madgrades-course-db](https://github.com/Madgrades/madgrades-course-db)'s releases. The [design](docs/design.md) describes where it's headed.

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

Then ask it for the version:

```sh
curl localhost:8080/v2/version
```

```json
{"name":"version","dataVersion":"v2026.1"}
```

The server listens on the address in `MADGRADES_ADDR`, `0.0.0.0:8080` by default, and logs at the level in `RUST_LOG`, `info` by default.

## Contributing

Issues and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) to run, test and change the server.

## License

[MIT](../LICENSE)
