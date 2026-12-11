//! OneUptime marketing site, blog engine, AI discovery, books reader, and reseller API (`#13770`).

pub mod assets;
pub mod blog;
pub mod books;
pub mod catalog;
pub mod github_stats;
pub mod jobs;
pub mod redirects;
pub mod reseller;
pub mod seo_feeds;
pub mod server;
pub mod templates;

pub use jobs::{spawn_home_background_jobs, HomeJobsConfig};
pub use server::{
    build_home_router, HomeServerConfig, HomeState, DEFAULT_HSTS_MAX_AGE_SECONDS,
    DEFAULT_TRUSTED_PROXY_HOPS,
};
