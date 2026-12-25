//! Source maps as OneUptime stores them, read when an exception is opened (#17142).

use crate::logged::Logged;
use ou_db_ch::gzip_compress;
use ou_model_hooks::telemetry_source_map::compress_source_map_brotli;
use ou_telemetry::source_maps::{resolve_frames_for_service, MinifiedStackFrame};
use sqlx::PgConnection;
use uuid::Uuid;

const MAP: &str = r#"{"version":3,"sources":["src/pay.ts"],"names":[],"mappings":"AAAA"}"#;
const RELEASE: &str = "2026.12.1";

/// What is kept of a map's JSON: its bytes, and the size it was stored with.
type Kept = Option<(Vec<u8>, usize)>;

/// Stores `kept` as the map of `bundle` in [`RELEASE`].
async fn store(
    connection: &mut PgConnection,
    (project, service): (Uuid, Uuid),
    bundle: &str,
    kept: &Kept,
) -> Result<(), Box<dyn std::error::Error>> {
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *connection)
        .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMap" ("_id", "version", "projectId", "serviceId",
               "serviceVersion", "bundlePath", "contentHash", "sizeInBytes")
           VALUES ($1, 1, $2, $3, $4, $5, $5, 100)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(service)
    .bind(RELEASE)
    .bind(bundle)
    .execute(&mut *connection)
    .await?;
    let Some((bytes, size)) = kept else {
        return Ok(());
    };
    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMapContent" ("_id", "version", "projectId", "serviceId",
               "contentHash", "sizeInBytes", "compressedContent")
           VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(service)
    .bind(bundle)
    .bind(i32::try_from(*size)?)
    .bind(bytes)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// A frame at the start of `bundle`.
fn frame_of(bundle: &str) -> MinifiedStackFrame {
    MinifiedStackFrame {
        function_name: "t".to_string(),
        file_name: format!("https://shop.example.com/{bundle}"),
        line_number: 1,
        column_number: Some(1),
        in_app: true,
    }
}

#[tokio::test]
async fn a_map_that_cannot_be_read_is_logged_with_its_bundle_and_its_release(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let owner @ (project, service) = (Uuid::new_v4(), Uuid::new_v4());
    let brotli = compress_source_map_brotli(MAP)?;
    let bundles: [(&str, Kept); 6] = [
        ("cut-short.js", Some((brotli[..20].to_vec(), MAP.len()))),
        ("gone.js", None),
        ("gzip.js", Some((gzip_compress(MAP.as_bytes())?, MAP.len()))),
        ("larger.js", Some((brotli.clone(), MAP.len() - 1))),
        ("no-map.js", Some((compress_source_map_brotli("[]")?, 2))),
        ("pay.js", Some((brotli, MAP.len()))),
    ];
    let mut tx = pool.begin().await?;
    for (bundle, kept) in &bundles {
        store(&mut tx, owner, bundle, kept).await?;
    }
    tx.commit().await?;

    let frames = bundles.each_ref().map(|(bundle, _)| frame_of(bundle));
    let (logged, _guard) = Logged::start();
    let answer = resolve_frames_for_service(
        Some(&pool),
        &project.to_string(),
        &service.to_string(),
        RELEASE,
        &frames,
        1024 * 1024,
    )
    .await;

    // The six maps are there, and one of them resolves its frame.
    assert_eq!((answer.source_map_count, answer.resolved_count), (6, 1));
    assert!(answer.frames[5].resolved);
    let said = logged.with("a stored source map cannot be read");
    assert_eq!(said.len(), 5, "{said:?}");
    for (bundle, _) in &bundles[..5] {
        let of_it: Vec<_> = said.iter().filter(|line| line.contains(bundle)).collect();
        assert!(
            of_it.len() == 1 && of_it[0].contains(RELEASE),
            "{bundle}: {said:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_frame_is_not_looked_up_in_the_map_of_another_bundle(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let owner @ (project, service) = (Uuid::new_v4(), Uuid::new_v4());
    let read = Some((compress_source_map_brotli(MAP)?, MAP.len()));
    let mut tx = pool.begin().await?;
    store(&mut tx, owner, "shop/pay.js", &None).await?;
    store(&mut tx, owner, "admin/pay.js", &read).await?;
    tx.commit().await?;

    let answer = resolve_frames_for_service(
        Some(&pool),
        &project.to_string(),
        &service.to_string(),
        RELEASE,
        &[frame_of("shop/pay.js"), frame_of("admin/pay.js")],
        1024 * 1024,
    )
    .await;

    // The map of `shop/pay.js` cannot be read.
    let resolved: Vec<bool> = answer.frames.iter().map(|frame| frame.resolved).collect();
    assert_eq!(resolved, [false, true]);
    Ok(())
}

/// Every map that a release may hold is found: ten thousand, the most that
/// `SOURCE_MAP_MAX_MAPS_PER_RELEASE` can be set to, the one that was uploaded first among them,
/// and a bundle that was uploaded twice at the same time takes nobody's place.
#[tokio::test]
async fn a_frame_resolves_through_the_first_of_ten_thousand_maps(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let owner @ (project, service) = (Uuid::new_v4(), Uuid::new_v4());
    let read = Some((compress_source_map_brotli(MAP)?, MAP.len()));
    let mut tx = pool.begin().await?;
    store(&mut tx, owner, "route-0.js", &read).await?;
    // After it, 9,999 other bundles, and 500 of them twice.
    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMap" ("version", "projectId", "serviceId",
               "serviceVersion", "bundlePath", "contentHash", "sizeInBytes", "createdAt")
           SELECT 1, $1, $2, $3, 'route-' || (1 + route % 9999) || '.js', 'none', 100,
               NOW() + route * INTERVAL '1 second'
           FROM generate_series(1, 10499) AS route"#,
    )
    .bind(project)
    .bind(service)
    .bind(RELEASE)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let answer = resolve_frames_for_service(
        Some(&pool),
        &project.to_string(),
        &service.to_string(),
        RELEASE,
        &[frame_of("route-0.js")],
        1024 * 1024,
    )
    .await;

    assert_eq!(
        (answer.source_map_count, answer.resolved_count),
        (10_000, 1)
    );
    Ok(())
}

/// What a resolve may read is spent on the maps that frames resolve through. Another map of the
/// same file name takes no place, and is not told as one that was too large.
#[tokio::test]
async fn only_the_maps_that_frames_resolve_through_count_towards_what_is_read(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let owner @ (project, service) = (Uuid::new_v4(), Uuid::new_v4());
    let read = Some((compress_source_map_brotli(MAP)?, MAP.len()));
    let mut tx = pool.begin().await?;
    // Each is stored with 100 bytes as its size.
    for bundle in ["shop/static/index.js", "blog/static/index.js", "pay.js"] {
        store(&mut tx, owner, bundle, &read).await?;
    }
    tx.commit().await?;

    let (logged, _guard) = Logged::start();
    let answer = resolve_frames_for_service(
        Some(&pool),
        &project.to_string(),
        &service.to_string(),
        RELEASE,
        &[
            frame_of("shop/static/index.js"),
            frame_of("checkout/pay.js"),
        ],
        200,
    )
    .await;

    assert_eq!(
        (answer.resolved_count, answer.source_maps_skipped_for_size),
        (2, 0)
    );
    let said = logged.with("SOURCE_MAP_MAX_BYTES_PER_RESOLVE");
    assert!(said.is_empty(), "{said:?}");
    Ok(())
}

/// A frame whose own map is too large to be read stays as it came, and the log says why. A map
/// whose size is not known counts as the largest that there can be.
#[tokio::test]
async fn a_frame_whose_map_is_too_large_is_not_looked_up_in_another(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let read = Some((compress_source_map_brotli(MAP)?, MAP.len()));
    for size in [None, Some(0_i32), Some(2_000_000)] {
        let owner @ (project, service) = (Uuid::new_v4(), Uuid::new_v4());
        let mut tx = pool.begin().await?;
        store(&mut tx, owner, "shop/pay.js", &read).await?;
        sqlx::query(r#"UPDATE "TelemetrySourceMap" SET "sizeInBytes" = $1 WHERE "projectId" = $2"#)
            .bind(size)
            .bind(project)
            .execute(&mut *tx)
            .await?;
        store(&mut tx, owner, "admin/static/pay.js", &read).await?;
        tx.commit().await?;

        let (logged, _guard) = Logged::start();
        let answer = resolve_frames_for_service(
            Some(&pool),
            &project.to_string(),
            &service.to_string(),
            RELEASE,
            &[frame_of("shop/pay.js"), frame_of("admin/static/pay.js")],
            1024 * 1024,
        )
        .await;

        let resolved: Vec<bool> = answer.frames.iter().map(|frame| frame.resolved).collect();
        assert_eq!(resolved, [false, true], "{size:?}");
        assert_eq!(answer.source_maps_skipped_for_size, 1, "{size:?}");
        let said = logged.with("SOURCE_MAP_MAX_BYTES_PER_RESOLVE");
        assert!(said.len() == 1 && said[0].contains(RELEASE), "{said:?}");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_maps_of_a_release_are_read_one_at_a_time() -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let owner @ (project, service) = (Uuid::new_v4(), Uuid::new_v4());
    // Sixty-four maps of 4 MB: 256 MB and more, were they all kept.
    let source = "x".repeat(4_000_000);
    let map = format!(
        r#"{{"version":3,"sources":["src/pay.ts"],"sourcesContent":["{source}"],"names":[],"mappings":"AAAA"}}"#
    );
    let kept = Some((compress_source_map_brotli(&map)?, map.len()));
    let bundles: Vec<String> = (0..64).map(|part| format!("part-{part}.js")).collect();
    let mut tx = pool.begin().await?;
    for bundle in &bundles {
        store(&mut tx, owner, bundle, &kept).await?;
    }
    tx.commit().await?;
    let frames: Vec<_> = bundles.iter().map(|bundle| frame_of(bundle)).collect();

    let before = ou_testkit::most_memory_kb()?;
    let answer = resolve_frames_for_service(
        Some(&pool),
        &project.to_string(),
        &service.to_string(),
        RELEASE,
        &frames,
        1024 * 1024 * 1024,
    )
    .await;
    let took = ou_testkit::most_memory_kb()? - before;

    assert_eq!(answer.resolved_count, 64);
    assert!(took < 120_000, "{took} kB");
    Ok(())
}
