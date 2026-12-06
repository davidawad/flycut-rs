//! Platform independent clipboard history and bezel state.
#![deny(missing_docs)]

pub mod action;
pub mod agent;
pub mod api;
pub mod bezel;
pub mod cleanup;
pub mod config;
pub mod events;
pub mod file_store;
pub mod finance;
pub mod history;
pub mod hooks;
pub mod image_store;
pub mod input;
pub mod key_bindings;
pub mod law;
pub mod live;
pub mod migrate;
pub mod modifiers;
pub mod packs;
pub mod paste;
pub mod plugins;
pub mod providers;
pub mod registry;
pub mod schema;
pub mod service;
pub mod stats;
pub mod transforms;
