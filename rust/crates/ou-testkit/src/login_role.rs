//! A role of PostgreSQL that a test changes: its password, as a person or a tool rotates it, and
//! the settings its sessions have.

use crate::{
    execute_admin, quote_pg_ident, run_detached, service_url, unique_name, TestkitError, PG_URL_VAR,
};

/// A superuser of a test's own, which logs in with a password. It is dropped with the fixture:
/// make it before the databases it is to own something in, which are then dropped first.
#[derive(Debug)]
pub struct TestPgRole {
    name: String,
    admin_url: String,
}

impl TestPgRole {
    /// Makes one on `OU_TEST_PG_URL`'s server, with `password`; `None` to skip.
    pub async fn create(password: &str) -> Result<Option<Self>, TestkitError> {
        let Some(admin_url) = service_url(PG_URL_VAR)? else {
            return Ok(None);
        };
        let name = unique_name("ou_test_role");
        let role = Self { name, admin_url };
        role.set("CREATE", "LOGIN SUPERUSER ", password).await?;
        Ok(Some(role))
    }

    /// Its name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Gives its sessions a setting that nobody has to ask for, such as a time zone.
    pub async fn give(&self, setting: &str, value: &str) -> Result<(), TestkitError> {
        let role = quote_pg_ident(&self.name);
        let statement = format!("ALTER ROLE {role} SET {setting} TO '{value}'");
        execute_admin(&self.admin_url, &statement).await
    }

    /// Changes its password, and ends the connections it has, which PostgreSQL would leave open.
    pub async fn rotate(&self, password: &str) -> Result<(), TestkitError> {
        self.set("ALTER", "", password).await?;
        self.disconnect().await
    }

    /// Ends the connections it has.
    pub async fn disconnect(&self) -> Result<(), TestkitError> {
        let end = format!(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = '{}'",
            self.name
        );
        execute_admin(&self.admin_url, &end).await
    }

    async fn set(&self, verb: &str, rights: &str, password: &str) -> Result<(), TestkitError> {
        let statement = format!(
            "{verb} ROLE {} {rights}PASSWORD '{}'",
            quote_pg_ident(&self.name),
            password.replace('\'', "''")
        );
        execute_admin(&self.admin_url, &statement).await
    }
}

impl Drop for TestPgRole {
    fn drop(&mut self) {
        let admin_url = self.admin_url.clone();
        let statement = format!("DROP ROLE IF EXISTS {}", quote_pg_ident(&self.name));
        run_detached(move || async move {
            let _ = execute_admin(&admin_url, &statement).await;
        });
    }
}
