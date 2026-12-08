# api.madgrades.com

The [Madgrades](https://madgrades.com) API: UW–Madison course and grade data, served as JSON by v1 and over gRPC by v2.

The Rails app in [`v1/`](v1/) serves the `/v1` API and the site at the root of api.madgrades.com, where you sign in to get an API token. See [its README](v1/README.md) to run it. [`v2/`](v2/) is the API's next version, a Rust server described in its [design](v2/docs/design.md).

## License

[MIT](LICENSE)
