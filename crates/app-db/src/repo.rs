//! Typed repositories. All SQL for a domain lives in its repository module.

pub mod automation;
pub mod diagnostics;
pub mod history;
pub mod known_hosts;
pub mod profiles;
pub mod settings;
pub mod settings_ui;
pub mod tunnel_rules;

pub use profiles::ProfilesRepo;
pub use settings::SettingsRepo;

use crate::Db;

/// Marker trait grouping repos bound to a `Db`.
pub trait WithDb: Sized {
    /// Creates the repository over `db`.
    fn new(db: Db) -> Self;
}
