//! The probe that a network site gives the devices that come to it without one.

use super::*;

/// The default probe of `site`, or of the nearest site above it that names one
/// (`resolveDefaultProbeIdForSite`). There is none either when the project may not use that
/// probe, or when it is gone.
///
/// A device takes it once, when it comes to the site: another default later is for the devices
/// that come after it.
pub(super) async fn default_probe_of_site(
    pool: &PgPool,
    site: Uuid,
) -> Result<Option<Uuid>, DbError> {
    let named: Option<(Uuid, bool)> = sqlx::query_as(
        r#"WITH RECURSIVE "upwards" AS (
             SELECT s."projectId", s."parentSiteId", s."probeId", 0 AS "above"
             FROM "NetworkSite" s WHERE s."_id" = $1 AND s."deletedAt" IS NULL
             UNION ALL
             SELECT u."projectId", s."parentSiteId", s."probeId", u."above" + 1
             FROM "upwards" u
             JOIN "NetworkSite" s ON s."_id" = u."parentSiteId" AND s."deletedAt" IS NULL
             WHERE u."probeId" IS NULL AND u."above" < $2
           )
           SELECT u."probeId",
                  EXISTS (SELECT 1 FROM "Probe" p
                          WHERE p."_id" = u."probeId" AND p."deletedAt" IS NULL
                            AND (p."projectId" = u."projectId"
                                 OR (p."isGlobalProbe" AND p."projectId" IS NULL)))
           FROM "upwards" u WHERE u."probeId" IS NOT NULL"#,
    )
    .bind(site)
    .bind(MAX_NETWORK_SITE_DEPTH)
    .fetch_optional(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?;
    match named {
        Some((probe, false)) => {
            tracing::error!(
                "Network site {site} gives its devices probe {probe}, which its project may not use or which is gone: the device is left without a probe."
            );
            Ok(None)
        }
        named => Ok(named.map(|(probe, _)| probe)),
    }
}
