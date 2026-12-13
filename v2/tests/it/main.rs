//! The integration tests, as one crate. Every file directly in `tests/` and
//! every `tests/<name>/main.rs` is its own test binary, so one root here
//! links the server once and lets the behaviors share `support` as an
//! ordinary module.

mod account_pages;
mod accounts;
mod api;
mod binary;
mod commands;
mod connect;
mod docs;
mod guide_links;
mod health;
mod icons;
mod import_v1;
mod limits;
mod mcp;
mod provenance;
mod redaction;
mod search_pages;
mod serve;
mod support;
mod v1;
