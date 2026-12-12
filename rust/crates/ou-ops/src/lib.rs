//! `oneuptime init`, `oneuptime doctor`, `oneuptime backup` and
//! `oneuptime restore`: what a self-hoster runs on a Docker Compose install,
//! ported from the Node and bash scripts they replace (`Scripts/Install`,
//! `backup.sh`, `restore.sh`). Each module names its Node or bash twin; what
//! they say, write and exit with is theirs, so an install can move between
//! them in either direction.

pub mod backup;
pub mod clickhouse;
pub mod compose;
pub mod console;
pub mod doctor;
pub mod dumps;
pub mod files;
pub mod http;
pub mod ingress;
pub mod install;
pub mod postgres;
pub mod report;
pub mod restore;
pub mod runner;
pub mod secrets;
pub mod settings;
pub mod verify;

/// The file every command reads its settings from, in the install's folder.
pub const CONFIG_FILE: &str = "config.env";

/// The template a new `config.env` is made from.
pub const CONFIG_TEMPLATE: &str = "config.example.env";

/// Where OneUptime's guides live.
pub const GUIDES_ORIGIN: &str = "https://oneuptime.com";
