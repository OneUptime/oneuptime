//! Where an SNMP trap is kept that comes from an address no device has: in a project that is
//! known to be the sender's, with the site to add it to (#18186).

use ou_db_pg::testing::fresh_pool;
use ou_monitor::snmp_trap_routing::{find_unmatched_trap_home, UnmatchedTrapHome};
use serde_json::json;
use sqlx::PgPool;
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

async fn project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, $1, $1) RETURNING "_id""#,
    )
    .bind(name)
    .fetch_one(pool)
    .await
}

/// A probe of `project`, or one that all projects share.
async fn probe(pool: &PgPool, project: Option<Uuid>, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Probe" ("version", "projectId", "isGlobalProbe", "name", "slug", "key",
                                "probeVersion")
           VALUES (1, $1, $2, $3, $3, $3, '18.8.0') RETURNING "_id""#,
    )
    .bind(project)
    .bind(project.is_none())
    .bind(name)
    .fetch_one(pool)
    .await
}

/// A site of `project` whose default probe is `probe`.
async fn site(pool: &PgPool, project: Uuid, probe: Uuid, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkSite" ("version", "projectId", "probeId", "name", "slug")
           VALUES (1, $1, $2, $3, $3) RETURNING "_id""#,
    )
    .bind(project)
    .bind(probe)
    .bind(name)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn a_trap_from_an_unknown_address_is_kept_where_its_login_says() -> Result<(), TestError> {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let acme = project(&pool, "acme").await?;
    let globex = project(&pool, "globex").await?;
    let initech = project(&pool, "initech").await?;
    let blocked = project(&pool, "blocked").await?;
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
        .bind(blocked)
        .execute(&pool)
        .await?;
    let own = probe(&pool, Some(acme), "own").await?;
    let shared = probe(&pool, None, "shared").await?;

    // Acme's sites, none of which has a device yet.
    let berlin = site(&pool, acme, own, "berlin").await?;
    let hamburg = site(&pool, acme, own, "hamburg").await?;
    let munich = site(&pool, acme, shared, "munich").await?;
    let of_blocked = site(&pool, blocked, shared, "of-blocked").await?;
    // Globex has a device on the shared probe, Initech nothing.
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("version", "projectId", "probeId", "name", "slug",
                                        "hostname")
           VALUES (1, $1, $2, 'Router', 'router', '10.90.0.1')"#,
    )
    .bind(globex)
    .bind(shared)
    .execute(&pool)
    .await?;

    let kept = |project_id: Uuid, site_id: Option<Uuid>| {
        let home = UnmatchedTrapHome {
            project_id,
            site_id,
        };
        Some(home)
    };
    let signed = "authPriv";
    for (case, probe, level, projects, sites, expected) in [
        // On a project's own probe every trap is the project's.
        (
            "not signed",
            own,
            "noAuthNoPriv",
            vec![],
            vec![],
            kept(acme, None),
        ),
        (
            "a device's login",
            own,
            signed,
            vec![acme],
            vec![],
            kept(acme, None),
        ),
        (
            "a site's login",
            own,
            signed,
            vec![acme],
            vec![berlin],
            kept(acme, Some(berlin)),
        ),
        (
            "two sites' login",
            own,
            signed,
            vec![acme],
            vec![berlin, hamburg],
            kept(acme, None),
        ),
        (
            "another probe's site",
            own,
            signed,
            vec![acme],
            vec![munich],
            kept(acme, None),
        ),
        (
            "of two sites one is another probe's",
            own,
            signed,
            vec![acme],
            vec![munich, berlin],
            kept(acme, Some(berlin)),
        ),
        // On a shared one only what one project signed that uses the probe.
        (
            "a site's login",
            shared,
            "authNoPriv",
            vec![acme],
            vec![munich],
            kept(acme, Some(munich)),
        ),
        (
            "a device's login",
            shared,
            signed,
            vec![globex],
            vec![],
            kept(globex, None),
        ),
        (
            "not signed",
            shared,
            "noAuthNoPriv",
            vec![acme],
            vec![munich],
            None,
        ),
        (
            "two projects' login",
            shared,
            signed,
            vec![acme, globex],
            vec![munich],
            None,
        ),
        (
            "not on this probe",
            shared,
            signed,
            vec![initech],
            vec![],
            None,
        ),
        (
            "not served",
            shared,
            signed,
            vec![blocked],
            vec![of_blocked],
            None,
        ),
        (
            "no such probe",
            Uuid::new_v4(),
            signed,
            vec![acme],
            vec![munich],
            None,
        ),
    ] {
        let trap = json!({
            "sourceIpAddress": "10.90.0.7", "snmpVersion": "3", "securityLevel": level,
            "signedBy": { "projectIds": projects, "siteIds": sites },
        });
        let home = find_unmatched_trap_home(&pool, probe, &trap).await?;
        assert_eq!(home, expected, "{case}: {trap}");
    }
    Ok(())
}
