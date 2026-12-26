//! Laterite core: the application kernel.
//!
//! The first crate of the Laterite content management framework. Provides
//! what every Laterite application starts from: layered configuration
//! loading, the framework error taxonomy, database connectivity and
//! migrations, module registration, and pagination primitives.

#![warn(missing_docs)]

pub mod access;
pub mod arrange;
pub mod cache;
pub mod capabilities;
pub mod command;
pub mod config;
pub mod crypt;
pub mod db;
pub mod error;
pub mod events;
pub mod extension;
pub mod i18n;
pub mod icons;
pub mod listeners;
pub mod mail;
pub mod markdown;
pub mod migration;
pub mod model;
pub mod module;
pub mod pagination;
pub mod parameters;
pub mod problem;
pub mod query;
pub mod queue;
pub mod record;
pub mod registry;
pub mod schedule;
pub mod scope;
pub mod search;
pub mod seed;
pub mod site;
pub mod source;
pub mod strata;
#[cfg(feature = "testing")]
pub mod testing;
pub mod theme;
pub mod validation;
pub mod yaml;

pub use cache::Cache;
pub use capabilities::CapabilitySet;
pub use command::{Command, CommandCx, CommandError, CommandReg};
pub use crypt::{Crypt, CryptError, MasterKey, SealedFile};
pub use db::Db;
pub use error::{CoreError, CoreResult};
pub use events::{Event, EventCx, EventError, EventListenerReg, Events, Listener};
pub use i18n::{
    collect_sources, plural_category, Arg, CatalogStore, PluralCategory, Text, Translator,
    PSEUDO_LOCALE,
};
pub use laterite_macros::Model;
pub use laterite_macros::{t, tn, tp};
pub mod manifest;
pub use listeners::{
    DeleteCascade, Encrypted, Footprints, Sluggable, SoftDeleteCascade, Timestamps,
};
pub use mail::Mail;
pub use migration::{
    bool_col, key_col, AdoptHistory, DbBackend, Migration, MigrationSet, Schema, SqlMigration,
};
/// The template engine of mail and themes, at the framework's version.
pub use minijinja;
pub use model::Model;
pub use module::{
    BootCx, Capability, Module, ModuleAbout, ModuleId, ModuleRegistry, SiteFilesCx, StaticSeedCx,
};
pub use query::AnyRowExt;
pub use queue::Queue;
pub use record::{
    Actor, AttrValue, ListenerTarget, ModelListener, ModelListenerReg, Op, Record, SaveCx, SavedCx,
};
pub use registry::{ContributeMode, ContributeOpts, Contribution, Registry};
pub use schedule::Schedule;
pub use scope::{QueryHook, QueryHookReg, ScopeCx, SoftDelete};
/// The query and schema builder, at the framework's version
/// (`use laterite_core::sea_query;`, which also serves `#[derive(Iden)]`).
pub use sea_query;
pub use seed::{Seeder, SeederSet};
/// JSON values, at the framework's version: descriptor data, events, component
/// data and settings all carry them.
pub use serde_json;
pub use site::{SiteContext, SiteFile};
/// The database driver, at the version the framework is built with. A plugin
/// reaches it here (`laterite_core::sqlx`) so its pools and rows are the
/// framework's own types.
pub use sqlx;
pub use validation::{validate, validate_fields, ErrorBag, FieldRules, Mode, Rule};
