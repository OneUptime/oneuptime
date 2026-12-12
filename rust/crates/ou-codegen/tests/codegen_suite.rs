//! Comprehensive determinism, budget, HTTP & structural guard test suite for `ou-codegen` (`#13757`).

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use ou_codegen::{
    category_for_table, check_shard_sizes, deterministic_gzip, discover_terraform_models,
    extract_pure_apache2_license, find_stale_pins, fnv1a32, generate_crossplane_provider,
    generate_openapi_spec, generate_terraform_provider, generated_file_path,
    newest_compatible_release, parse_go_mod_requires, render_stale_pins_markdown, sha256_hex,
    shard_name, shard_names, shard_of, should_exclude_api_for_permissions, to_go_pascal,
    to_snake_case, CrossplaneGenerateOptions, OpenApiBuildOptions, OpenApiError, OpenApiHttpState,
    OpenApiVersion, QueryOperatorFamily, SemVer, TerraformCodegenError, TerraformGenerateOptions,
    API_RESOURCE_CATEGORIES, K8S_PIN_VERSION, MAX_SHARD_BYTES, OPENAPI_MAX_GZIP_BYTES,
    OPENAPI_MAX_JSON_BYTES, SHARD_COUNT, UPJET_MODULE, UPJET_PIPELINE_STEPS, UPJET_VERSION,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn openapi_3_1_and_3_0_determinism_budget_operators_and_http_handler() -> TestResult {
    // 1. Byte-for-byte determinism across two independent full OpenAPI 3.1 runs
    let opts_31 = OpenApiBuildOptions {
        version: OpenApiVersion::V3_1,
        api_version: "18.8.0".to_string(),
        server_url: "https://oneuptime.com".to_string(),
        groups: None,
    };
    let run_a = generate_openapi_spec(&opts_31)?;
    let run_b = generate_openapi_spec(&opts_31)?;
    assert_eq!(run_a.json_sha256, run_b.json_sha256);
    assert_eq!(run_a.gzip_sha256, run_b.gzip_sha256);
    assert_eq!(run_a.json_bytes, run_b.json_bytes);
    assert_eq!(run_a.gzip_bytes, run_b.gzip_bytes);
    assert!(
        run_a.pg_model_count > 50,
        "expected full Schema-IR PG models"
    );
    assert!(
        run_a.ch_model_count > 0,
        "expected ClickHouse telemetry models"
    );
    assert!(run_a.json_bytes.len() <= OPENAPI_MAX_JSON_BYTES);
    assert!(run_a.gzip_bytes.len() <= OPENAPI_MAX_GZIP_BYTES);
    // Verify gzip deterministic header bytes: mtime bytes [4..8] == 0, OS byte [9] == 3 (Unix)
    assert_eq!(&run_a.gzip_bytes[4..8], &[0, 0, 0, 0]);
    assert_eq!(run_a.gzip_bytes[9], 3);
    assert_eq!(run_a.document["openapi"], "3.1.0");
    assert_eq!(
        run_a.document["components"]["securitySchemes"]["ApiKey"]["name"],
        "APIKey"
    );
    assert!(run_a.document["components"]["schemas"]["Base__id"].is_object());
    assert!(run_a.document["components"]["responses"]["BadRequest"].is_object());

    // 2. OpenAPI 3.0.0 parity mode emits `"nullable": true`
    let opts_30 = OpenApiBuildOptions {
        version: OpenApiVersion::V3_0,
        ..opts_31.clone()
    };
    let spec_30 = generate_openapi_spec(&opts_30)?;
    assert_eq!(spec_30.document["openapi"], "3.0.0");
    assert!(spec_30.document.get("jsonSchemaDialect").is_none());
    let json_30_str = String::from_utf8(spec_30.json_bytes.to_vec())?;
    assert!(json_30_str.contains("\"nullable\":true"));

    // 3. Query operator matrix (EntityArray MUST NOT include NotEqual!)
    assert_eq!(
        QueryOperatorFamily::for_column_type(Some("MonitorSteps")).operators(),
        &["IsNull", "NotNull"]
    );
    assert!(QueryOperatorFamily::for_column_type(Some("ShortText"))
        .operators()
        .contains(&"Search"));
    assert!(QueryOperatorFamily::for_column_type(Some("Number"))
        .operators()
        .contains(&"InBetween"));
    assert!(QueryOperatorFamily::for_column_type(Some("ObjectID"))
        .operators()
        .contains(&"Includes"));
    assert!(QueryOperatorFamily::for_column_type(Some("JSON"))
        .operators()
        .contains(&"Search"));
    assert!(QueryOperatorFamily::for_column_type(Some("Boolean"))
        .operators()
        .contains(&"EqualToOrNull"));
    let entity_ops = QueryOperatorFamily::for_column_type(Some("EntityArray")).operators();
    assert!(entity_ops.contains(&"Includes"));
    assert!(!entity_ops.contains(&"NotEqual"));

    // 4. Permission filter & category mapping across all 21 API_RESOURCE_CATEGORIES
    assert_eq!(API_RESOURCE_CATEGORIES.len(), 21);
    assert!(should_exclude_api_for_permissions(&[]));
    assert!(should_exclude_api_for_permissions(&[
        "Public",
        "CurrentUser"
    ]));
    assert!(!should_exclude_api_for_permissions(&["ProjectOwner"]));
    for (tbl, is_tel, expected) in [
        ("Log", true, "telemetry"),
        ("Incident", false, "incidents"),
        ("Alert", false, "alerts"),
        ("Monitor", false, "monitors"),
        ("OnCallDutyPolicy", false, "on-call"),
        ("StatusPage", false, "status-pages"),
        ("Slo", false, "slos"),
        ("Service", false, "services"),
        ("KubernetesCluster", false, "kubernetes"),
        ("CloudCost", false, "billing"),
        ("CloudAccount", false, "cloud"),
        ("Workflow", false, "workflows"),
        ("DataSecurityRule", false, "data-security"),
        ("DataObservabilityCheck", false, "data-observability"),
        ("SecurityScan", false, "security"),
        ("AiAgent", false, "ai"),
        ("TeamMember", false, "teams"),
        ("ServerMonitor", false, "infrastructure"),
        ("Project", false, "project"),
        ("Label", false, "core"),
    ] {
        assert_eq!(category_for_table(tbl, is_tel), expected);
    }

    // Invalid group returns UnknownGroup
    let bad_group = generate_openapi_spec(&OpenApiBuildOptions {
        groups: Some(BTreeSet::from(["nonexistent-group".to_string()])),
        ..opts_31
    });
    assert!(matches!(bad_group, Err(OpenApiError::UnknownGroup(_))));

    // 5. Live HTTP handler `GET /api/openapi/spec`: CSV 400, bad group 400, gzip + ETag + 304, plain JSON gunzip
    let http_state = Arc::new(OpenApiHttpState::new(
        "18.8.0",
        "https://api.acme.test",
        OpenApiVersion::V3_1,
    ));
    let app = http_state.into_router();

    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/openapi/spec?output-type=csv")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/openapi/spec?group=bogus")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );

    let r_gz = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/openapi/spec?group=incidents,monitors")
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_gz.status(), StatusCode::OK);
    assert_eq!(
        r_gz.headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    let etag = r_gz
        .headers()
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .ok_or("etag")?
        .to_string();
    let r_304 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/openapi/spec?group=incidents,monitors")
                .header(header::ACCEPT_ENCODING, "gzip")
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_304.status(), StatusCode::NOT_MODIFIED);

    let r_plain = app
        .oneshot(
            Request::builder()
                .uri("/api/openapi/spec?group=incidents")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_plain.status(), StatusCode::OK);
    let plain_bytes = r_plain.into_body().collect().await?.to_bytes();
    let plain_val: serde_json::Value = serde_json::from_slice(&plain_bytes)?;
    assert_eq!(plain_val["servers"][0]["url"], "https://api.acme.test");

    let gz_check = deterministic_gzip(b"deterministic")?;
    assert_eq!(
        sha256_hex(&gz_check),
        sha256_hex(&deterministic_gzip(b"deterministic")?)
    );
    Ok(())
}

#[test]
fn terraform_32_shard_fnv1a_determinism_collision_and_license_stripping() -> TestResult {
    // 1. Exact FNV-1a 32-bit shard parity
    assert_eq!(SHARD_COUNT, 32);
    assert_eq!(shard_names().len(), 32);
    assert_eq!(shard_name(7), "shard07");
    // Standard FNV-1a-32 test vectors: "" -> 0x811c9dc5, "a" -> 0xe40c292c
    assert_eq!(fnv1a32(""), 0x811c_9dc5);
    assert_eq!(fnv1a32("a"), 0xe40c_292c);
    let mon_path = generated_file_path("resource_monitor.go");
    assert!(mon_path.starts_with("internal/provider/shard"));
    assert_eq!(to_snake_case("StatusPageDomain"), "status_page_domain");
    assert_eq!(to_snake_case("HTTPMethod"), "http_method");
    assert_eq!(to_go_pascal("status_page_domain"), "StatusPageDomain");

    // 2. Pure Apache-2.0 LICENSE stripping (drops ee/ preamble)
    let root_lic =
        "OneUptime Enterprise preamble (ee/)\n\nApache License\nVersion 2.0, January 2004\n";
    let pure = extract_pure_apache2_license(root_lic);
    assert!(pure.starts_with("Apache License"));
    assert!(!pure.contains("Enterprise"));

    // 3. Full Schema-IR -> OpenAPI -> 32-shard Terraform provider generation & byte-for-byte determinism
    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let tf_opts = TerraformGenerateOptions {
        version: "18.8.0".to_string(),
        root_license_text: root_lic.to_string(),
        name_overrides: BTreeMap::new(),
    };
    let tf_a = generate_terraform_provider(&spec.document, &tf_opts)?;
    let tf_b = generate_terraform_provider(&spec.document, &tf_opts)?;
    assert_eq!(tf_a.files, tf_b.files);
    assert!(tf_a.resource_count > 50);
    assert!(tf_a.data_source_count >= tf_a.resource_count);
    check_shard_sizes(&tf_a.shard_sizes)?;

    // Verify all 32 shards blank-imported in internal/provider/all/all.go
    let all_go = tf_a
        .files
        .get("internal/provider/all/all.go")
        .ok_or("missing all.go")?;
    for s in shard_names() {
        assert!(
            all_go.contains(&format!("/{s}\"")),
            "missing shard {s} import"
        );
    }
    let manifest = tf_a
        .files
        .get("terraform-registry-manifest.json")
        .ok_or("missing manifest")?;
    assert!(manifest.contains("\"6.0\""));
    let goreleaser = tf_a
        .files
        .get(".goreleaser.yml")
        .ok_or("missing goreleaser")?;
    assert!(goreleaser.contains("CGO_ENABLED=0"));
    assert!(goreleaser.contains("CommitDate"));
    let version_file = tf_a.files.get("VERSION").ok_or("missing VERSION")?;
    assert!(version_file.starts_with("18.8.0\n"));

    // Write generated provider to temp directory
    let dir = tempdir()?;
    tf_a.write_to_dir(dir.path())?;
    assert!(dir.path().join("internal/provider/all/all.go").is_file());
    assert!(dir.path().join("go.mod").is_file());
    assert!(dir.path().join("main.go").is_file());

    // 4. Shard size guard rejects > 6 MiB
    let mut oversized = BTreeMap::new();
    oversized.insert("shard00".to_string(), MAX_SHARD_BYTES + 1);
    assert!(matches!(
        check_shard_sizes(&oversized),
        Err(TerraformCodegenError::ShardTooLarge { .. })
    ));

    // 5. Resource name collision detection fails loudly!
    let colliding_spec = json!({
        "tags": [
            { "name": "FooBar", "x-oneuptime-table": "FooBar" },
            { "name": "Foo_Bar", "x-oneuptime-table": "Foo_Bar" }
        ],
        "paths": {},
        "components": { "schemas": {} }
    });
    assert!(matches!(
        discover_terraform_models(&colliding_spec, &BTreeMap::new()),
        Err(TerraformCodegenError::NameCollision { .. })
    ));

    // Verify shard_of determinism
    assert_eq!(
        shard_of("resource_incident.go"),
        shard_of("resource_incident.go")
    );
    Ok(())
}

#[test]
fn crossplane_upjet_generation_determinism_and_minor_locked_pin_checker() -> TestResult {
    assert_eq!(UPJET_PIPELINE_STEPS.len(), 10);

    let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
    let cp_opts = CrossplaneGenerateOptions::default();
    let cp_a = generate_crossplane_provider(&spec.document, &cp_opts)?;
    let cp_b = generate_crossplane_provider(&spec.document, &cp_opts)?;
    assert_eq!(cp_a.files, cp_b.files);
    assert!(cp_a.reference_resource_count > 10);
    assert!(cp_a.server_owned_resource_count > 10);

    let go_mod = cp_a.files.get("go.mod").ok_or("missing go.mod")?;
    assert!(go_mod.contains(UPJET_MODULE));
    assert!(go_mod.contains(UPJET_VERSION));
    assert!(go_mod.contains(K8S_PIN_VERSION));
    assert!(go_mod.contains("tool ("));
    assert!(go_mod.contains("replace ("));

    let zz_refs = cp_a
        .files
        .get("config/zz_references.go")
        .ok_or("missing zz_references.go")?;
    assert!(zz_refs.contains("var generatedReferences"));
    let zz_so = cp_a
        .files
        .get("config/zz_server_owned.go")
        .ok_or("missing zz_server_owned.go")?;
    assert!(zz_so.contains("var generatedServerOwned"));
    assert!(zz_so.contains("var generatedSharedUpdateOnly"));

    // Write to temp dir with static files copied in sorted order
    let static_src = tempdir()?;
    std::fs::create_dir_all(static_src.path().join("hack"))?;
    std::fs::write(
        static_src.path().join("hack/boilerplate.go.txt"),
        "// Apache 2.0\n",
    )?;
    let out_dir = tempdir()?;
    cp_a.write_to_dir(out_dir.path(), Some(static_src.path()))?;
    assert!(out_dir.path().join("hack/boilerplate.go.txt").is_file());
    assert!(out_dir.path().join("config/zz_references.go").is_file());

    // Pin checker: minor-locked policy for MOVES_WITH_UPJET & k8s.io/* vs unlocked latest stable!
    assert!(SemVer::parse_stable("v1.2.3").is_some());
    assert!(SemVer::parse_stable("v1.2.3-rc.1").is_none());
    assert_eq!(
        newest_compatible_release(
            &[
                "v0.35.9".to_string(),
                "v0.35.12".to_string(),
                "v0.36.0".to_string(),
                "v0.35.13-rc.1".to_string()
            ],
            Some((0, 35))
        )
        .as_deref(),
        Some("v0.35.12")
    );

    let parsed_mod = parse_go_mod_requires(go_mod);
    assert_eq!(
        parsed_mod.get(UPJET_MODULE).map(String::as_str),
        Some(UPJET_VERSION)
    );

    let upjet_requires = BTreeMap::from([
        ("k8s.io/api".to_string(), "v0.35.0".to_string()),
        (
            "github.com/crossplane/crossplane-runtime/v2".to_string(),
            "v2.0.0".to_string(),
        ),
    ]);
    let pinned = BTreeMap::from([
        ("k8s.io/api".to_string(), "v0.35.10".to_string()),
        (UPJET_MODULE.to_string(), "v2.5.1".to_string()),
    ]);
    let available = BTreeMap::from([
        (
            "k8s.io/api".to_string(),
            vec![
                "v0.35.10".to_string(),
                "v0.35.11".to_string(),
                "v0.36.0".to_string(), // Must NOT jump to 0.36.0 because minor-locked to Upjet 0.35!
            ],
        ),
        (
            UPJET_MODULE.to_string(),
            vec!["v2.5.1".to_string(), "v2.6.0".to_string()],
        ),
    ]);
    let stale = find_stale_pins(&pinned, &upjet_requires, &available);
    assert_eq!(stale.len(), 2);
    let k8s_stale = stale
        .iter()
        .find(|s| s.module == "k8s.io/api")
        .ok_or("k8s stale")?;
    assert_eq!(k8s_stale.newest_compatible, "v0.35.11");
    assert!(k8s_stale.minor_locked);

    let upjet_stale = stale
        .iter()
        .find(|s| s.module == UPJET_MODULE)
        .ok_or("upjet stale")?;
    assert_eq!(upjet_stale.newest_compatible, "v2.6.0");
    assert!(!upjet_stale.minor_locked);

    let md = render_stale_pins_markdown(&stale);
    assert!(md.contains("minor-locked to Upjet"));
    assert!(md.contains("latest stable"));
    assert!(render_stale_pins_markdown(&[]).contains("up to date"));

    Ok(())
}
