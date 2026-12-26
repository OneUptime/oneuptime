//! Where a status page, a public dashboard or a form is read: the address by which emails,
//! messages and links name it (Node's `UsableCustomDomain`). Everything that names one asks here,
//! so that all of it names the same.

use std::collections::HashMap;

use sqlx::PgPool;
use uuid::Uuid;

/// Where the custom domains of status pages are kept, and the column that says whose one is.
const STATUS_PAGE_DOMAINS: (&str, &str) = ("StatusPageDomain", "statusPageId");

/// A custom domain that a page was given, and how far it has come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomDomain {
    /// `status.example.com`.
    pub full_domain: String,
    /// OneUptime's certificate for it is in place.
    pub is_ssl_provisioned: bool,
    /// It has a certificate that the project uploaded.
    pub is_custom_certificate: bool,
    /// Its DNS record was found.
    pub is_cname_verified: bool,
}

/// Where an installation serves its pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageAddresses {
    /// The installation's own address, without a slash at its end.
    installation: String,
    issues_free_certificates: bool,
}

impl PageAddresses {
    /// The pages of the installation at `installation`, such as `https://oneuptime.example.com`.
    /// Where it `issues_free_certificates`, a custom domain opens nothing before it has one; where
    /// it does not, the certificates are up to its own proxy.
    pub fn new(installation: &str, issues_free_certificates: bool) -> Self {
        Self {
            installation: installation.trim_end_matches('/').to_owned(),
            issues_free_certificates,
        }
    }

    /// The installation's own address.
    pub fn installation(&self) -> &str {
        &self.installation
    }

    /// The address of a page: a custom domain that is live, the first in `domains` where several
    /// are equally so, else `path` on the installation.
    pub fn address_of(&self, domains: &[CustomDomain], path: &str) -> String {
        let Some(domain) = self.live_domain(domains) else {
            return format!("{}{path}", self.installation);
        };
        // Without a certificate of its own it is served as the installation is.
        let is_https = domain.is_ssl_provisioned
            || domain.is_custom_certificate
            || self.installation.starts_with("https://");
        let protocol = if is_https { "https" } else { "http" };
        format!("{protocol}://{}", domain.full_domain.trim())
    }

    /// One with OneUptime's certificate in place, else one with an uploaded certificate whose
    /// record was found, else, where the installation issues no certificates, one whose record was
    /// found.
    fn live_domain<'a>(&self, domains: &'a [CustomDomain]) -> Option<&'a CustomDomain> {
        let first = |is_live: fn(&CustomDomain) -> bool| {
            domains
                .iter()
                .find(|domain| !domain.full_domain.trim().is_empty() && is_live(domain))
        };
        first(|domain| domain.is_ssl_provisioned)
            .or_else(|| first(|domain| domain.is_custom_certificate && domain.is_cname_verified))
            .or_else(|| {
                first(|domain| domain.is_cname_verified).filter(|_| !self.issues_free_certificates)
            })
    }

    /// The address of the status page `id`.
    ///
    /// # Errors
    ///
    /// When its domains cannot be read.
    pub async fn of_status_page(&self, pool: &PgPool, id: Uuid) -> Result<String, sqlx::Error> {
        let domains = custom_domains_of(pool, STATUS_PAGE_DOMAINS, &[id]).await?;
        Ok(self.of_page_among(id, &domains))
    }

    /// The address of each of the status pages `ids`.
    ///
    /// # Errors
    ///
    /// When their domains cannot be read.
    pub async fn of_status_pages(
        &self,
        pool: &PgPool,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, sqlx::Error> {
        let domains = custom_domains_of(pool, STATUS_PAGE_DOMAINS, ids).await?;
        let addresses = ids
            .iter()
            .map(|id| (*id, self.of_page_among(*id, &domains)));
        Ok(addresses.collect())
    }

    /// The address of the status page `id`, whose domains are among `domains`.
    fn of_page_among(&self, id: Uuid, domains: &HashMap<Uuid, Vec<CustomDomain>>) -> String {
        let domains = domains.get(&id).map(Vec::as_slice).unwrap_or_default();
        self.address_of(domains, &format!("/status-page/{id}"))
    }
}

/// The custom domains that `table` keeps for each of `ids`, the newest first. Its column `owner`
/// says whose a domain is.
///
/// # Errors
///
/// When they cannot be read.
pub async fn custom_domains_of(
    pool: &PgPool,
    (table, owner): (&str, &str),
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<CustomDomain>>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "{owner}", "fullDomain", "isSslProvisioned", "isCustomCertificate",
                  "isCnameVerified"
           FROM "{table}"
           WHERE "{owner}" = ANY($1) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id""#
    );
    let rows: Vec<(Uuid, String, bool, bool, bool)> =
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ids)
            .fetch_all(pool)
            .await?;
    let mut domains: HashMap<Uuid, Vec<CustomDomain>> = HashMap::new();
    for (owner, full_domain, is_ssl_provisioned, is_custom_certificate, is_cname_verified) in rows {
        domains.entry(owner).or_default().push(CustomDomain {
            full_domain,
            is_ssl_provisioned,
            is_custom_certificate,
            is_cname_verified,
        });
    }
    Ok(domains)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{fresh_pool, store_record};
    use serde_json::json;

    fn domain(name: &str, certificate: bool, uploaded: bool, record: bool) -> CustomDomain {
        CustomDomain {
            full_domain: name.to_string(),
            is_ssl_provisioned: certificate,
            is_custom_certificate: uploaded,
            is_cname_verified: record,
        }
    }

    #[test]
    fn a_page_is_named_by_the_domain_that_opens_it() {
        let issuing = PageAddresses::new("https://oneuptime.example.com/", true);
        let behind_a_proxy = PageAddresses::new("https://oneuptime.example.com", false);
        // Each one opens the page sooner than those before it.
        let domains = [
            domain("", true, false, true),
            domain("new.example.com", false, false, false),
            domain("uploaded-only.example.com", false, true, false),
            domain("record.example.com", false, false, true),
            domain("uploaded.example.com", false, true, true),
            domain("certificate.example.com", true, false, false),
        ];
        let on_oneuptime = "https://oneuptime.example.com/status-page/1";
        let [record, uploaded, certificate] = [
            "https://record.example.com",
            "https://uploaded.example.com",
            "https://certificate.example.com",
        ];
        for (known, when_issuing, when_behind_a_proxy) in [
            (3, on_oneuptime, on_oneuptime),
            (4, on_oneuptime, record),
            (5, uploaded, uploaded),
            (6, certificate, certificate),
        ] {
            let domains = &domains[..known];
            let address = issuing.address_of(domains, "/status-page/1");
            assert_eq!(address, when_issuing, "{known}");
            let address = behind_a_proxy.address_of(domains, "/status-page/1");
            assert_eq!(address, when_behind_a_proxy, "{known}");
        }
    }

    #[test]
    fn a_domain_without_a_certificate_answers_by_the_protocol_of_the_installation() {
        let installation = PageAddresses::new("http://oneuptime.example.com", false);
        for (certificate, uploaded, address) in [
            (false, false, "http://status.example.com"),
            (false, true, "https://status.example.com"),
            (true, false, "https://status.example.com"),
        ] {
            let domains = [domain("status.example.com", certificate, uploaded, true)];
            assert_eq!(installation.address_of(&domains, "/form/1"), address);
        }
        let address = installation.address_of(&[], "/form/1");
        assert_eq!(address, "http://oneuptime.example.com/form/1");
    }

    #[tokio::test]
    async fn each_status_page_is_named_by_its_newest_live_domain(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_database, pool) = ou_testkit::or_skip!(fresh_pool().await?);
        let [shop, blog, bare] = [(); 3].map(|()| Uuid::new_v4());
        for (page, name, day, is_live, is_deleted) in [
            (shop, "old.shop.example.com", 1, true, false),
            (shop, "shop.example.com", 2, true, false),
            (shop, "new.shop.example.com", 3, false, false),
            (shop, "gone.shop.example.com", 4, true, true),
            (blog, "blog.example.com", 1, true, false),
        ] {
            let at = format!("2026-01-0{day}T00:00:00Z");
            let row = json!({
                "_id": Uuid::new_v4(),
                "version": 1,
                "projectId": Uuid::new_v4(),
                "domainId": Uuid::new_v4(),
                "statusPageId": page,
                "subdomain": "",
                "fullDomain": name,
                "cnameVerificationToken": name,
                "isCnameVerified": is_live,
                "isSslProvisioned": is_live,
                "createdAt": at,
                "deletedAt": is_deleted.then_some(at.as_str()),
            });
            let row = row.as_object().ok_or("a row is an object")?;
            store_record(&pool, "StatusPageDomain", row).await?;
        }
        let installation = PageAddresses::new("https://oneuptime.example.com", true);
        let on_oneuptime = format!("https://oneuptime.example.com/status-page/{bare}");
        let expected = HashMap::from([
            (shop, "https://shop.example.com".to_string()),
            (blog, "https://blog.example.com".to_string()),
            (bare, on_oneuptime),
        ]);
        for (page, address) in &expected {
            assert_eq!(&installation.of_status_page(&pool, *page).await?, address);
        }
        let pages = [shop, blog, bare];
        let addresses = installation.of_status_pages(&pool, &pages).await?;
        assert_eq!(addresses, expected);
        Ok(())
    }
}
