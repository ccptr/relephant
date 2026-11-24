//! relephant: a data provider service for launchers.
//!
//! Providers are loaded through the C ABI in `include/relephant/provider.h`,
//! either from shared objects or linked in at build time (see [`builtin`]).

pub mod builtin;
pub mod client;
pub mod config;
pub mod fuzzy;
pub mod launch;
pub mod proto;
pub mod protocol;
pub mod provider;
pub mod server;
pub mod service;
