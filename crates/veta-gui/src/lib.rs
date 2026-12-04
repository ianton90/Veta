//! Veta's desktop interface, built with iced.
//!
//! The iced state ([`app`]) holds the open documents ([`document`]: a core
//! `DataFrame` each) plus GUI-only state (tabs, grid scroll positions,
//! panes, settings). Messages that change data are turned into document
//! commands; see `docs/ARCHITECTURE.md`.

mod app;
mod dialogs;
mod document;
mod fonts;
mod grid;
pub mod i18n;
mod panes;
mod platform;
mod ribbon;
mod settings;

pub use app::run;
