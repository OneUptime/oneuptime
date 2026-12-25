//! Cloud costs as people read them: where the money goes, and every cost
//! of a period as a FOCUS 1.2 file (`Types/Cloud/CloudCost*` and
//! `Server/Utils/CloudCost/*`). What reads the costs reads them as its
//! caller may - the routes, and the scheduled reports each reader gets.

pub mod accounts;
pub mod allocation;
pub mod breakdown;
pub(crate) mod by_tag;
pub mod csv;
pub mod days;
pub mod export;
pub mod focus;
pub mod numbers;
pub mod platforms;
pub mod reader;
pub mod routes;
pub mod rules;
pub mod summary;
pub mod view_routes;
