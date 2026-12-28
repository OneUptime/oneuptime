//! The orders of the documentation's SQL monitor, on a PostgreSQL whose times are local ones.

use crate::{execute_admin, TestPgDatabase, TestPgRole, TestkitError, PG_URL_VAR};
use url::Url;

/// A shop writes when each order was cancelled by its own clock, in a column without a time zone.
/// The login that reads them has that time zone, and a way of its own to write dates
/// (`ALTER ROLE ... SET`). One order was cancelled a minute ago and one an hour ago.
#[derive(Debug)]
pub struct CancelledOrders {
    url: Url,
    // Dropped in this order: the login once nothing refers to it.
    _database: TestPgDatabase,
    _login: TestPgRole,
}

impl CancelledOrders {
    /// The documentation's query: how many were cancelled in the last five minutes. It is one.
    pub const QUERY: &'static str = "SELECT COUNT(*) AS cancelled
FROM orders
WHERE status = 'CANCELLED'
  AND created_at > NOW() - INTERVAL '5 minutes';";
    /// The login's time zone: five hours and a half ahead of UTC, on every day of the year.
    pub const TIME_ZONE: &'static str = "Asia/Kolkata";
    /// How dates are written for it.
    pub const DATE_STYLE: &'static str = "SQL, DMY";

    /// Makes them on `OU_TEST_PG_URL`'s server; `None` to skip.
    pub async fn create() -> Result<Option<Self>, TestkitError> {
        const PASSWORD: &str = "the-shop-s-password";
        let (Some(login), Some(database)) = (
            TestPgRole::create(PASSWORD).await?,
            TestPgDatabase::create_empty().await?,
        ) else {
            return Ok(None);
        };
        login.give("TimeZone", Self::TIME_ZONE).await?;
        login.give("DateStyle", Self::DATE_STYLE).await?;
        let orders = format!(
            "CREATE TABLE orders (status text, created_at timestamp);
             INSERT INTO orders SELECT 'CANCELLED', NOW() AT TIME ZONE '{}' - age::interval
             FROM (VALUES ('1 minute'), ('1 hour')) AS cancelled (age)",
            Self::TIME_ZONE
        );
        execute_admin(database.url(), &orders).await?;

        let invalid = |reason: String| TestkitError::InvalidUrl {
            var: PG_URL_VAR,
            reason,
        };
        let mut url = Url::parse(database.url()).map_err(|error| invalid(error.to_string()))?;
        url.set_username(login.name())
            .and_then(|()| url.set_password(Some(PASSWORD)))
            .map_err(|()| invalid("the URL cannot hold credentials".to_string()))?;
        Ok(Some(Self {
            url,
            _database: database,
            _login: login,
        }))
    }

    /// The database they are in, and the login: a connection URL.
    pub fn url(&self) -> &Url {
        &self.url
    }
}
