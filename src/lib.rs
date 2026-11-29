//! Library crate exposing the internals of `openvpn-status` so they can be
//! exercised by the integration test suite in `tests/`. The binary in
//! `src/main.rs` is a thin wrapper over these modules.

pub mod config;
pub mod db;
pub mod geoip;
pub mod metrics;
pub mod openvpn;
pub mod state;
pub mod web;
