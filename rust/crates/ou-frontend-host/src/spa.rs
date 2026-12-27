//! What the server serves the frontends' pages with: which addresses are whose
//! (`RouteReservations`), the installation's own name (`ProductBranding`), whose page a host's is
//! ([`FrontendDomainResolver`]), the environment the pages are given, the pages' feeds
//! ([`PageFeeds`]) and the install scripts (`/install/:name[/:file]`, `#13756`). The pages
//! themselves are ou-app's.

pub use crate::public_pages::inline_script_json;

mod branding_and_resolver;
mod env_and_assets;
mod feeds;
#[cfg(any(test, feature = "testing"))]
mod in_memory_resolver;
mod install_scripts;
mod routing;

#[cfg(any(test, feature = "testing"))]
pub use branding_and_resolver::StaticProductBrandingProvider;
pub use branding_and_resolver::{
    apply_product_branding_to_manifest, replace_product_name_words, request_access_token,
    CustomDomainKind, DefaultProductBrandingProvider, FrontendDomainResolver, ProductBranding,
    ProductBrandingProvider, PublicDashboardDocumentMeta, RequestSession, SessionReadError,
    StatusPageDocumentMeta, DEFAULT_PRODUCT_NAME, NOT_A_MASTER_ADMIN_MESSAGE,
};
pub use env_and_assets::*;
pub use feeds::{Feed, PageFeeds};
#[cfg(any(test, feature = "testing"))]
pub use in_memory_resolver::InMemoryFrontendResolver;
pub use install_scripts::{
    get_install_script_entry, get_install_script_file, install_not_found_text, served_version,
    stamp_diagnose_script, InstallScriptEntry, InstallScriptHost, DIAGNOSE_SCRIPT_FILE,
    INSTALL_NOT_FOUND_HEADLINE, INSTALL_SCRIPTS, INSTALL_SCRIPTS_ROUTE, INSTALL_SCRIPT_FILE,
    TROUBLESHOOT_SCRIPT_FILE,
};
pub use routing::*;
