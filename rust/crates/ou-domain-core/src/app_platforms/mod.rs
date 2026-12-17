//! App Platforms' reads that are more than a table's CRUD (#14663): the
//! strip on App Platforms' Overview, counted on the server
//! ([`summary`]), and what Azure says now of an App Service app's
//! instances, deployments and image ([`app_service_activity`], read with
//! [`app_service_answers`]).

pub mod app_service_activity;
pub mod app_service_answers;
pub mod summary;
