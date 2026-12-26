//! What Data Observability reads a PostgreSQL or MySQL database with, wherever it is read: on
//! OneUptime's workers, from a connection string saved on the store, and on the Database Agent
//! beside a database server, with that agent's own logins (#11148). Node kept it in
//! `Common/Utils/DataObservability/DatabaseAgent` and copied it byte for byte into the agent.
//!
//! - [`work`]: the conversation between the server and the agent, read strictly on both sides;
//! - [`statements`]: every statement there is - the catalog's, and each check's, built from its
//!   type and the names it reads, its values bound;
//! - [`rows`]: what the rows of those statements say;
//! - [`session`]: a read-only session, every statement in a read-only transaction of its own,
//!   with time limits;
//! - [`catalog`]: a catalog read with them;
//! - [`reader`]: one database read for a work item, on the agent;
//! - `connection_string`: how to connect as a string people saved asks, which only the server
//!   and the probe do;
//! - [`probe_variable`]: the environment variable of a probe that holds such a string.

pub mod catalog;
pub mod check_types;
#[cfg(feature = "openssl")]
pub mod connection_string;
pub mod js;
pub mod probe_variable;
pub mod reader;
pub mod refused_tls;
pub mod rows;
pub mod session;
pub mod statements;
pub mod work;
