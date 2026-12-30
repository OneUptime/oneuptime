use super::*;
use async_trait::async_trait;
use chrono::Duration as ChronoDuration;
use ou_cache::{CacheBackend, CacheError};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use std::sync::Arc;

fn parent(
    platform: DiscoveryPlatform,
    id: u128,
    identifier: &str,
    seen: Option<i64>,
) -> DiscoveryParent {
    DiscoveryParent {
        platform,
        id: Uuid::from_u128(id),
        project_id: Uuid::from_u128(7),
        identifier: identifier.to_string(),
        last_seen_at: seen,
    }
}

#[test]
fn parents_are_visited_from_the_cursor_and_wrap_around() {
    let parents = vec![
        parent(DiscoveryPlatform::Docker, 3, "c", None),
        parent(DiscoveryPlatform::Kubernetes, 1, "a", None),
        parent(DiscoveryPlatform::Podman, 2, "b", None),
    ];
    let ids = |ordered: Vec<DiscoveryParent>| -> Vec<u128> {
        ordered.iter().map(|parent| parent.id.as_u128()).collect()
    };
    assert_eq!(
        ids(order_parents_for_run(parents.clone(), None)),
        vec![1, 2, 3]
    );
    // The previous run stopped at 2: this one starts just after it.
    let cursor = parent_rotation_key(&parents[2]);
    assert_eq!(
        ids(order_parents_for_run(parents.clone(), Some(&cursor))),
        vec![3, 1, 2]
    );
    let last = parent_rotation_key(&parents[0]);
    assert_eq!(
        ids(order_parents_for_run(parents, Some(&last))),
        vec![1, 2, 3]
    );
}

#[test]
fn of_two_parents_with_one_identifier_the_one_seen_last_is_kept() {
    let (kept, skipped) = dedupe_parents_by_identifier(vec![
        parent(DiscoveryPlatform::Docker, 1, "Host-A", Some(10)),
        parent(DiscoveryPlatform::Docker, 2, " host-a ", Some(20)),
        parent(DiscoveryPlatform::Podman, 3, "host-a", None),
    ]);
    let ids = |list: &[DiscoveryParent]| list.iter().map(|p| p.id.as_u128()).collect::<Vec<_>>();
    assert_eq!(ids(&kept), vec![2, 3]);
    assert_eq!(ids(&skipped), vec![1]);
}

#[test]
fn fnv_1a_is_javascripts() {
    // `hashText("")` and `hashText("a")` as Node computes them.
    assert_eq!(hash_text(""), 0x811c_9dc5);
    assert_eq!(hash_text("a"), 0xe40c_292c);
}

#[test]
fn a_crash_looping_pod_proves_no_lifetime() {
    let row = KubernetesPodRow {
        name: "pg-0".to_string(),
        phase: Some("Running".to_string()),
        containers: json!([{ "name": "postgres", "ready": false, "state": "waiting" }]),
        ready_condition: json!({ "status": "False", "lastTransitionTime": "2026-12-19T10:00:00Z" }),
        timing: MemberTiming {
            last_seen_at: Some(3_600_000),
            resource_creation_timestamp: Some(0),
            created_at: None,
        },
        ..KubernetesPodRow::default()
    };
    assert!(!is_running_kubernetes_member(&row, "postgres"));
    assert!(!has_proven_lifetime(&kubernetes_member_timing(
        &row, "postgres"
    )));
    let serving = KubernetesPodRow {
        containers: json!([{ "name": "postgres", "ready": true, "state": "running" }]),
        ready_condition: json!({ "status": "True", "lastTransitionTime": "1970-01-01T00:55:00Z" }),
        ..row
    };
    assert!(is_running_kubernetes_member(&serving, "postgres"));
    // Ready only five minutes before it was last seen.
    assert!(!has_proven_lifetime(&kubernetes_member_timing(
        &serving, "postgres"
    )));
}

#[test]
fn container_database_helpers_cover_platform_timings_projection_capping_and_grouping() {
    // DiscoveryPlatform labels & column names.
    for plat in [
        DiscoveryPlatform::Kubernetes,
        DiscoveryPlatform::Docker,
        DiscoveryPlatform::Podman,
    ] {
        assert!(!plat.kind_label().is_empty());
        assert!(!plat.parent_table().0.is_empty());
        assert!(!plat.database_parent_column().is_empty());
        let p = DiscoveryParent {
            platform: plat,
            id: Uuid::from_u128(1),
            project_id: Uuid::from_u128(2),
            identifier: "id-1".to_string(),
            last_seen_at: Some(100),
        };
        assert!(!parent_label(&p).is_empty());
    }

    // dedupe_parents_by_identifier tie-breaks equal last_seen_at by smaller UUID.
    let pid = Uuid::from_u128(1);
    let p_hi = DiscoveryParent {
        platform: DiscoveryPlatform::Docker,
        id: Uuid::from_u128(9),
        project_id: pid,
        identifier: "host-x".to_string(),
        last_seen_at: Some(50),
    };
    let p_lo = DiscoveryParent {
        platform: DiscoveryPlatform::Docker,
        id: Uuid::from_u128(2),
        project_id: pid,
        identifier: "host-x".to_string(),
        last_seen_at: Some(50),
    };
    let (kept, skipped) = dedupe_parents_by_identifier(vec![p_hi, p_lo]);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].id, Uuid::from_u128(2));
    assert_eq!(skipped.len(), 1);

    // is_fresh_member with None timestamps and text_time date formats.
    assert!(is_fresh_member(None, Some(100)));
    assert!(is_fresh_member(Some(100), None));
    assert!(text_time(Some(&json!(""))).is_none());
    assert!(text_time(Some(&json!("2026-06-01T10:00:00"))).is_some());
    assert!(text_time(Some(&json!("2026-06-01 10:00:00"))).is_some());
    assert!(text_time(Some(&json!("2026-06-01"))).is_some());

    // Kubernetes pod projection, missing images, owner references, and run states.
    let pod_non_running = KubernetesPodRow {
        name: "pg-0".to_string(),
        phase: Some("Succeeded".to_string()),
        ..KubernetesPodRow::default()
    };
    assert!(!is_running_kubernetes_member(&pod_non_running, "pg"));
    assert!(!is_running_kubernetes_member(
        &KubernetesPodRow {
            name: "pg-1".to_string(),
            phase: Some("Running".to_string()),
            containers: json!([{ "name": "pg", "ready": false, "state": "other" }]),
            ..KubernetesPodRow::default()
        },
        "pg"
    ));
    assert!(is_running_kubernetes_member(
        &KubernetesPodRow {
            name: "pg-2".to_string(),
            phase: Some("Running".to_string()),
            containers: json!([{ "name": "pg" }]),
            ..KubernetesPodRow::default()
        },
        ""
    ));

    // Ready=True uses max(created, lastTransitionTime); Ready=False with running ready container keeps created.
    let ready_later = KubernetesPodRow {
        name: "pg-3".to_string(),
        containers: json!([{ "name": "pg", "ready": true, "state": "running" }]),
        ready_condition: json!({ "status": "True", "lastTransitionTime": "2026-06-01T00:00:00Z" }),
        timing: MemberTiming {
            last_seen_at: Some(2_000_000_000_000),
            resource_creation_timestamp: Some(1_000),
            created_at: None,
        },
        ..KubernetesPodRow::default()
    };
    assert!(kubernetes_member_timing(&ready_later, "pg")
        .resource_creation_timestamp
        .is_some_and(|t| t > 1_000));

    // Empty name -> None; container ports (numeric, string, object, bad) + non-string command + image fill.
    assert!(to_kubernetes_pod_like(&KubernetesPodRow::default(), &[]).is_none());
    let empty_spec_pod = KubernetesPodRow {
        namespace_key: "prod".to_string(),
        name: "pg-0".to_string(),
        containers: json!("not-an-array"),
        owner_references: json!([{ "kind": "StatefulSet", "name": "pg" }]),
        ..KubernetesPodRow::default()
    };
    assert!(is_missing_images(&empty_spec_pod));
    assert_eq!(stateful_set_owner_names(&empty_spec_pod), vec!["pg"]);
    let pod_like = to_kubernetes_pod_like(
        &empty_spec_pod,
        &[("pg".to_string(), "postgres:16".to_string())],
    );
    assert!(pod_like.is_some());

    let partial_pod = KubernetesPodRow {
        namespace_key: "prod".to_string(),
        name: "pg-1".to_string(),
        containers: json!([
            "not-an-object",
            {
                "name": "pg",
                "ports": [5432, "5433", { "containerPort": 5434 }, "bad", 1.5],
                "command": ["postgres", 123]
            }
        ]),
        owner_references: json!("invalid"),
        ..KubernetesPodRow::default()
    };
    assert!(is_missing_images(&partial_pod));
    let filled = to_kubernetes_pod_like(
        &partial_pod,
        &[("pg".to_string(), "postgres:16".to_string())],
    );
    assert!(filled.is_some());

    // cap_groups past MAX_DATABASES_PER_PARENT keeps exact cap deterministically.
    let many: Vec<usize> = (0..(MAX_DATABASES_PER_PARENT + 5)).collect();
    let capped = cap_groups(many, |n| format!("db-{n}"), "host-1", "salt-1");
    assert_eq!(capped.len(), MAX_DATABASES_PER_PARENT);

    // group_container_databases: dedup duplicate container names, Swarm outranks Compose,
    // valid 64-hex containerId recorded, running member with proven lifetime sets may_create.
    let full_id = "a".repeat(64);
    let rows = vec![
        ContainerRow {
            name: "pg-a".to_string(),
            container_id: Some(full_id.clone()),
            image_name: Some("postgres:16.2".to_string()),
            state: Some("running".to_string()),
            labels: json!({ "com.docker.compose.project": "orders", "com.docker.compose.service": "db" }),
            timing: MemberTiming {
                last_seen_at: Some(10_000_000),
                resource_creation_timestamp: Some(0),
                created_at: None,
            },
        },
        ContainerRow {
            name: "pg-a".to_string(),
            container_id: Some(full_id.clone()),
            image_name: Some("postgres:16.2".to_string()),
            state: Some("running".to_string()),
            labels: json!({ "com.docker.compose.project": "orders", "com.docker.compose.service": "db" }),
            timing: MemberTiming {
                last_seen_at: Some(10_000_000),
                resource_creation_timestamp: Some(0),
                created_at: None,
            },
        },
        ContainerRow {
            name: "pg-b".to_string(),
            container_id: Some("short".to_string()),
            image_name: Some("postgres:16.2".to_string()),
            state: Some("running".to_string()),
            labels: json!({ "com.docker.swarm.service.name": "orders-db" }),
            timing: MemberTiming {
                last_seen_at: Some(10_000_000),
                resource_creation_timestamp: Some(9_999_000),
                created_at: None,
            },
        },
        ContainerRow {
            name: "redis-1".to_string(),
            container_id: None,
            image_name: Some("redis:7".to_string()),
            state: Some("running".to_string()),
            labels: json!({}),
            timing: MemberTiming {
                last_seen_at: Some(10_000_000),
                resource_creation_timestamp: Some(0),
                created_at: None,
            },
        },
    ];
    let grouped = group_container_databases(&rows);
    assert_eq!(grouped.len(), 2);
    let pg_grp = grouped.iter().find(|g| g.workload_name == "orders-db");
    assert_eq!(
        pg_grp.map(|g| g.workload_kind),
        Some(ContainerWorkloadKind::SwarmService)
    );
    assert_eq!(pg_grp.map(|g| g.container_ids.len()), Some(1));
    assert_eq!(pg_grp.map(|g| g.may_create), Some(true));

    // Keys & workload_settings env parsing with warnings/clamping.
    assert!(!key_for_kubernetes_pod("p1", "c1", "ns1", "pod-1").is_empty());
    assert!(!key_for_kubernetes_deployment("p1", "c1", "ns1", "dep-1").is_empty());
    let env = ou_config::EnvSource::from_pairs([
        ("DATABASE_SERVER_COLLECTOR_STALE_MINUTES", "not-an-int"),
        ("DATABASE_SERVER_AUTO_ARCHIVE_DAYS", "0"),
    ]);
    let ws = workload_settings(&env);
    assert!(ws.collector_silence_minutes >= MIN_COLLECTOR_STALE_MINUTES);
    assert!(ws.auto_archive_days >= MIN_AUTO_ARCHIVE_DAYS);
}

#[derive(Debug)]
struct FailingCursorCache;

#[async_trait]
impl CacheBackend for FailingCursorCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("cursor read failed".to_string()))
    }

    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("cursor write failed".to_string()))
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Ok(())
    }
}

#[tokio::test]
async fn container_database_discovery_edge_paths_cover_stale_empty_dupes_budget_and_cursor_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    // 1. Empty DB -> 0 parents visited.
    let empty_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(ou_cache::LocalCacheBackend::new(64)),
    );
    let report_empty = CronRunReport::new();
    assert_eq!(
        discover_container_databases(&empty_deps, &JobDeadline::none(), &report_empty).await,
        0
    );

    let project_id = Uuid::new_v4();
    let project_id_2 = Uuid::new_v4();
    for (pid, slug_prefix) in [
        (project_id, "container-edge"),
        (project_id_2, "container-dup"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug)
               VALUES ($1, NOW(), NOW(), 1, 'ContainerEdge', $2)"#,
        )
        .bind(pid)
        .bind(format!("{slug_prefix}-{}", pid.simple()))
        .execute(&pool)
        .await?;
    }

    // 2. Seed:
    //    - Duplicate DockerHost sharing identifier `dup-docker` across two projects (older one skipped!)
    //    - Blank-identifier DockerHost (skipped during listing)
    //    - Empty DockerHost (0 containers -> rows.is_empty() early return)
    //    - Stale DockerHost (containers lastSeenAt > 30 min ago -> STALE_HOST_INVENTORY_MS skip)
    //    - PodmanHost with 2 distinct database containers under auto-create budget=1 -> over_budget > 0!
    let insert_docker = |pid: Uuid, name: &str, ident: &str, seen_mins_ago: i64| {
        let pool = pool.clone();
        let name = name.to_string();
        let ident = ident.to_string();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "DockerHost"
                   ("_id", "createdAt", "updatedAt", version, "projectId", name, slug,
                    "hostIdentifier", "otelCollectorStatus", "lastSeenAt")
                   VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'connected', $6)"#,
            )
            .bind(id)
            .bind(pid)
            .bind(&name)
            .bind(format!("{name}-{}", &id.simple().to_string()[..8]))
            .bind(&ident)
            .bind(Utc::now() - ChronoDuration::minutes(seen_mins_ago))
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };

    let _blank_ident = insert_docker(project_id, "blank-host", "   ", 0).await?;
    let _dup_old = insert_docker(project_id, "dup-old", " dup-docker ", 5).await?;
    let _dup_new = insert_docker(project_id, "dup-new", "dup-docker", 0).await?;
    let stale_host = insert_docker(project_id, "stale-host", "stale-docker", 0).await?;

    // Stale container (> 30 min old lastSeenAt) on stale_host.
    sqlx::query(
        r#"INSERT INTO "DockerResource"
           ("_id", "createdAt", "updatedAt", version, "projectId", "dockerHostId",
            kind, name, "containerId", "imageName", state, labels, "lastSeenAt", "resourceCreationTimestamp")
           VALUES ($1, NOW() - INTERVAL '1 hour', NOW(), 1, $2, $3,
            'Container', 'old-pg', 'cid-old', 'postgres:16', 'running', '{}'::jsonb,
            NOW() - INTERVAL '30 minutes', NOW() - INTERVAL '1 hour')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(stale_host)
    .execute(&pool)
    .await?;

    // Connected PodmanHost with 2 distinct database containers (postgres + redis).
    let podman_host = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "PodmanHost"
           ("_id", "createdAt", "updatedAt", version, "projectId", name, slug,
            "hostIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES ($1, NOW(), NOW(), 1, $2, 'podman-a', $3, 'podman-host-a', 'connected', NOW())"#,
    )
    .bind(podman_host)
    .bind(project_id)
    .bind(format!(
        "podman-a-{}",
        &podman_host.simple().to_string()[..8]
    ))
    .execute(&pool)
    .await?;
    for (cname, cid, img) in [
        ("orders-pg", "pm-cid-1", "postgres:16.2"),
        ("cache-redis", "pm-cid-2", "redis:7.2"),
    ] {
        sqlx::query(
            r#"INSERT INTO "PodmanResource"
               ("_id", "createdAt", "updatedAt", version, "projectId", "podmanHostId",
                kind, name, "containerId", "imageName", state, labels, "lastSeenAt", "resourceCreationTimestamp")
               VALUES ($1, NOW() - INTERVAL '30 minutes', NOW(), 1, $2, $3,
                'Container', $4, $5, $6, 'running', '{}'::jsonb,
                NOW(), NOW() - INTERVAL '30 minutes')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(podman_host)
        .bind(cname)
        .bind(cid)
        .bind(img)
        .execute(&pool)
        .await?;
    }

    // Run with FailingCursorCache AND DATABASE_SERVER_AUTO_CREATE_BUDGET=1:
    // exercises cursor get failure, cursor set failure (twice, exercising cursor_writable toggle),
    // duplicate host warning, empty host, stale host, Podman discovery, and over_budget warning!
    let mut budget_env = ou_config::EnvSource::new();
    budget_env.set("DATABASE_SERVER_AUTO_CREATE_BUDGET", "1");
    let deps_failing_cache = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(FailingCursorCache),
    )
    .with_env(budget_env);
    let report_live = CronRunReport::new();
    let visited =
        discover_container_databases(&deps_failing_cache, &JobDeadline::none(), &report_live).await;
    assert_eq!(visited, 3);
    FailingCursorCache.delete("noop").await?;

    // Verify exactly 1 DatabaseServer was created due to budget=1 (and 1 deferred over budget).
    let created_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DatabaseServer" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(created_count, 1);

    // 3. Passed deadline logs stopped_at_deadline warning and visits 0 parents.
    let passed = JobDeadline::none();
    passed.end(DeadlineReason::Timeout("deadline passed".to_string()));
    let report_dl = CronRunReport::new();
    assert_eq!(
        discover_container_databases(&empty_deps, &passed, &report_dl).await,
        0
    );

    Ok(())
}
