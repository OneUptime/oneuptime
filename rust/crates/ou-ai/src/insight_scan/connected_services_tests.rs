use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn read_blast_radius_by_service_id(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: &[String],
) -> Result<HashMap<String, ServiceBlastRadius>, sqlx::Error> {
    let graph = read_service_graph(pool, project_id, service_ids).await?;
    Ok(graph.blast_radius(&|_| true))
}

#[tokio::test]
async fn connected_services_covers_empty_isolated_multi_hop_and_dedupe_graphs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'SvcGraphProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("svcgraph-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // Use a single concrete slice type (&[String]) across every call so all branches
    // accumulate in one monomorphization of read_service_graph.
    let invalid_ids = vec![String::new(), "not-a-uuid".to_string()];
    assert!(
        read_blast_radius_by_service_id(&pool, project_id, invalid_ids.as_slice())
            .await?
            .is_empty()
    );
    assert!(
        read_adjacent_service_ids_by_service_id(&pool, project_id, invalid_ids.as_slice())
            .await?
            .is_empty()
    );

    let svc_a = Uuid::new_v4();
    let svc_b = Uuid::new_v4();
    let svc_c = Uuid::new_v4();
    let only_a = vec![svc_a.to_string()];

    // 2. Services with no inventory items -> empty
    assert!(
        read_blast_radius_by_service_id(&pool, project_id, only_a.as_slice())
            .await?
            .is_empty()
    );

    // 3. Seed InventoryItem rows for svc_a, svc_b, svc_c, plus a non-Service node
    for (key, rtype, rid) in [
        ("svc:a", "Service", svc_a),
        ("svc:b", "Service", svc_b),
        ("svc:c", "Service", svc_c),
        ("db:main", "DatabaseServer", Uuid::new_v4()),
    ] {
        sqlx::query(
            r#"INSERT INTO "InventoryItem" (
                   "_id", "version", "projectId", "entityKey", "entityType", "resourceType", "resourceId"
               ) VALUES ($1, 1, $2, $3, $4, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(key)
        .bind(rtype)
        .bind(rid)
        .execute(&pool)
        .await?;
    }

    // Items present but NO relationships -> empty
    assert!(
        read_blast_radius_by_service_id(&pool, project_id, only_a.as_slice())
            .await?
            .is_empty()
    );

    // 4. Relationships: A -> B, C -> B, B -> db:main (ignored non-Service),
    //    B -> B (self ignored), and empty-key edge (ignored).
    for (from_k, to_k) in [
        ("svc:a", "svc:b"),
        ("svc:c", "svc:b"),
        ("svc:b", "db:main"),
        ("svc:b", "svc:b"),
        ("", "svc:b"),
    ] {
        sqlx::query(
            r#"INSERT INTO "InventoryItemRelationship" (
                   "_id", "version", "projectId", "fromEntityKey", "toEntityKey", "relationshipType"
               ) VALUES ($1, 1, $2, $3, $4, 'depends-on')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(from_k)
        .bind(to_k)
        .execute(&pool)
        .await?;
    }

    let a_key = svc_a.to_string().to_lowercase();
    let b_key = svc_b.to_string().to_lowercase();
    let c_key = svc_c.to_string().to_lowercase();

    // Query only B (forces neighbour_keys lookup for A and C + duplicate dedupe!)
    let b_dup = vec![svc_b.to_string().to_uppercase(), svc_b.to_string()];
    let blast = read_blast_radius_by_service_id(&pool, project_id, b_dup.as_slice()).await?;
    assert_eq!(
        blast.get(&b_key),
        Some(&ServiceBlastRadius {
            connected_service_count: 2,
            dependent_service_count: 2,
        })
    );

    // A service that is set apart is not counted; without the last one there is no radius.
    let graph = read_service_graph(&pool, project_id, b_dup.as_slice()).await?;
    let without_a = graph.blast_radius(&|id| id != a_key);
    assert_eq!(
        without_a.get(&b_key),
        Some(&ServiceBlastRadius {
            connected_service_count: 1,
            dependent_service_count: 1,
        })
    );
    assert!(graph.blast_radius(&|_| false).is_empty());
    // Who calls whom, of those that were asked for.
    assert!(graph.calls(svc_a, svc_b) && graph.calls(svc_c, svc_b));
    assert!(!graph.calls(svc_b, svc_a) && !graph.calls(svc_b, svc_b));

    let a_and_b = vec![svc_a.to_string(), svc_b.to_string()];
    let adj =
        read_adjacent_service_ids_by_service_id(&pool, project_id, a_and_b.as_slice()).await?;
    assert!(adj
        .get(&a_key)
        .is_some_and(|s| s.contains(&b_key) && s.len() == 1));
    assert!(adj
        .get(&b_key)
        .is_some_and(|s| s.contains(&a_key) && s.contains(&c_key) && s.len() == 2));

    Ok(())
}
