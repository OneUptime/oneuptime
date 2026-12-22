//! Watchlists' values from a file, from an address and the records that read them (Node's
//! `SecurityWatchlistAPI`, `SecurityWatchlistItemService.importValues`,
//! `SecurityWatchlistUrlImport` and `SecurityWatchlistReadersQuery`):
//!
//! - [`import_file`]: a file or a paste of values, read as Import Values reads it;
//! - [`import`]: the values put on a list, added or replacing what it holds;
//! - [`url_read`]: `SecurityWatchlists:ReadListsFromUrls` and Read Now, which make a list what the
//!   file at its address holds;
//! - [`readers`]: what reads each list - rules, Security Events monitors and hunts;
//! - [`routes`]: the three routes the Watchlists pages ask.

pub mod import;
pub mod import_file;
pub mod readers;
pub(crate) mod routes;
pub mod url_read;
