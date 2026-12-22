//! Hooks for `VercelMarketplaceInstallation` (Node's `VercelMarketplaceInstallationService`).
//!
//! An installation's access token is for the server's own calls to Vercel, and is never served:
//! not even to a master admin, whom the table's empty permissions let read the installations
//! through the API. With it a reader could change the environment variables of every Vercel
//! project connected to the installation. A read by anyone but OneUptime leaves the token out of
//! what it selects (Node's `onBeforeFind`), and out of every row it hands back - a read that
//! selects nothing, or nothing else, reads every column. The server's own reads of the token
//! (`ou-ee`'s Vercel integration) are OneUptime's.

use async_trait::async_trait;
use ou_db_pg::{DbError, FindBy, HookContext, ModelHooks, OnFind, PgRow};

/// The column holding an installation's Vercel access token.
pub const ACCESS_TOKEN_COLUMN: &str = "accessToken";

/// Model hooks for `VercelMarketplaceInstallation`.
#[derive(Debug, Default, Clone, Copy)]
pub struct VercelMarketplaceInstallationHooks;

#[async_trait]
impl ModelHooks for VercelMarketplaceInstallationHooks {
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if !find_by.props.is_root {
            if let Some(select) = find_by.select.as_mut() {
                select.remove(ACCESS_TOKEN_COLUMN);
            }
        }
        Ok(OnFind::new(find_by))
    }

    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        if !on_find.find_by.props.is_root {
            for row in &mut rows {
                row.remove(ACCESS_TOKEN_COLUMN);
            }
        }
        Ok(rows)
    }
}
