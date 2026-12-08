# api.madgrades.com

The [Madgrades](https://madgrades.com) API: UW–Madison course and grade data, served as JSON by v1 and over gRPC by v2.

**API v1 is deprecated.** It still runs, but it gets no new features and will be turned off; the date will be announced on the [docs](https://api.madgrades.com/docs) with notice. New integrations should use v2. The [migration guide](https://api.madgrades.com/docs/migrate-from-v1) maps every v1 endpoint to v2.

[`v2/`](v2/) is the API, a Rust server described in its [design](v2/docs/design.md), which serves api.madgrades.com, its docs and the pages where you get an API token, and forwards `/v1` to the Rails app in [`v1/`](v1/). See [v1's README](v1/README.md) to run it.

## License

[MIT](LICENSE)
