//! The common core: reading the system, sampling and history.
pub mod cleanup;
pub mod diskmap;
pub mod editors;
pub mod health;
pub mod history;
pub mod logo;
pub mod model;
pub mod recycle;
pub mod roles;
pub mod sampler;
pub mod security;
pub mod sys;
pub mod update;
pub mod watch;

#[cfg(feature = "gui")]
pub mod app;
#[cfg(feature = "gui")]
pub mod tray;
