//! OneUptime marketing site, blog engine, AI discovery, books reader, and reseller API (`#13770`).

pub mod assets;
pub mod blog;
pub mod books;
pub mod catalog;
pub mod github_stats;
pub mod redirects;
pub mod reseller;
pub mod seo_feeds;
pub mod server;
pub mod templates;

pub use server::{build_home_router, HomeServerConfig, HomeState};
