//! Full OpenStack cloud collection orchestration (`OpenStackCollector.collect`).

use super::*;

/// Runs one full OpenStack cloud collection (`OpenStackCollector.collect`).
pub async fn collect_openstack(
    job: &OpenStackCollectionJob,
    deps: &OpenStackCollectorDeps,
) -> OpenStackCollectionReport {
    let started_at = deps.clock.now_ms();
    let mut report = OpenStackCollectionReport {
        open_stack_cloud_id: job.open_stack_cloud_id.clone(),
        settings_version: job.settings_version,
        collected_at: iso_ms(started_at),
        status: "Failed".to_string(),
        error_code: None,
        error_message: None,
        presented_certificate: None,
        summary: None,
        resource_metrics: None,
        resource_logs: None,
        duration_in_ms: 0,
    };

    let address = match normalize_openstack_auth_url(&job.auth_url) {
        Ok(addr) => addr,
        Err(err) => {
            report.error_code = Some(OpenStackCollectionErrorCode::InvalidAddress);
            report.error_message = Some(err);
            return report;
        }
    };

    let credential_key = get_openstack_credential_key(
        &job.open_stack_cloud_id,
        &address.url,
        &job.credential,
        &job.trusted_certificate_fingerprints,
    );
    let keystone_key = format!("{credential_key}/keystone");
    let regions_key = format!("{credential_key}/regions");

    let error_ctx = OpenStackTopLevelErrorContext {
        deps,
        credential_key: &credential_key,
        keystone_key: &keystone_key,
        regions_key: &regions_key,
        job_regions: &job.regions,
        host: &address.host,
        port: address.port,
    };

    let budget_in_ms = deps
        .collection_timeout_in_ms
        .unwrap_or_else(|| get_collection_budget_in_ms(job.collection_interval_in_minutes));
    let deadline_at = started_at + budget_in_ms;

    if let Some(held) = deps.memory.backoff.check(&keystone_key, started_at) {
        report.error_code = Some(held.code);
        report.error_message = Some(format!(
            "{} The probe asks again at {}.",
            held.message,
            iso_ms(held.next_try_at)
        ));
        report.presented_certificate = held.presented_certificate;
        let known = recall_known_openstack_regions(deps, &job.regions, &regions_key);
        let readings = login_failure_readings(&known, held.code, started_at);
        report.resource_metrics = Some(
            build_openstack_otlp_metrics(&readings, &deps.scope_version, None).resource_metrics,
        );
        report.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;
        return report;
    }

    let transport = (deps.create_transport)(
        job.trusted_certificate_fingerprints.clone(),
        Arc::clone(&deps.resolve),
    );

    let session_result = open_openstack_session(
        &address.url,
        &job.credential,
        &credential_key,
        &transport,
        deps,
        started_at,
        deadline_at,
    )
    .await;

    let session = match session_result {
        Ok(s) => s,
        Err(err) => {
            record_openstack_top_level_error(&mut report, &err, &error_ctx);
            report.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;
            return report;
        }
    };

    deps.memory.backoff.record_success(&keystone_key);
    deps.memory.set_session(
        credential_key.clone(),
        session.get_token(),
        session.get_refused_reads(),
        deps.clock.now_ms(),
    );

    let token = session.get_token();
    let regions_in_catalog = get_openstack_catalog_regions(&token.catalog);
    if regions_in_catalog.is_empty() {
        let err = OpenStackTransportError::Collection {
            code: OpenStackCollectionErrorCode::NoCatalog,
            message: "Keystone gave this credential a token with no endpoints in it, so the probe cannot tell where any service answers. Scope the credential to a project.".to_string(),
        };
        record_openstack_top_level_error(&mut report, &err, &error_ctx);
        report.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;
        return report;
    }

    let wanted = if !job.regions.is_empty() {
        job.regions.clone()
    } else {
        regions_in_catalog.clone()
    };
    let regions: Vec<String> = wanted
        .iter()
        .filter(|r| regions_in_catalog.contains(*r))
        .cloned()
        .collect();
    let missing: Vec<String> = wanted
        .iter()
        .filter(|r| !regions_in_catalog.contains(*r))
        .cloned()
        .collect();

    if regions.is_empty() {
        let err = OpenStackTransportError::Collection {
            code: OpenStackCollectionErrorCode::RegionNotFound,
            message: format!(
                "The catalog has no region named {}. It names {}.",
                missing.join(", "),
                regions_in_catalog.join(", ")
            ),
        };
        record_openstack_top_level_error(&mut report, &err, &error_ctx);
        report.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;
        return report;
    }

    deps.memory
        .remember(regions_key.clone(), regions.clone(), started_at);

    let get_projects = create_project_reader(
        address.url.clone(),
        Arc::clone(&transport),
        Arc::clone(&session),
        Arc::clone(&deps.clock),
        deps.request_timeout_in_ms,
        deadline_at,
        regions[0].clone(),
    );

    let is_summary_now = is_summary_mode_for_regions(job, deps, &credential_key, &regions);
    let plan_now = deps.clock.now_ms();
    let outputs = OpenStackSharedOutputs {
        inventories: Arc::new(
            (0..regions.len())
                .map(|_| Mutex::new(OpenStackInventoryByService::default()))
                .collect(),
        ),
        compute_microversions: Arc::new(Mutex::new(BTreeMap::new())),
        instance_read_modes: Arc::new(Mutex::new(BTreeMap::new())),
    };

    let plan = plan_openstack_service_runs(&OpenStackPlanInputs {
        job,
        deps,
        auth_url: &address.url,
        credential_key: &credential_key,
        token: &token,
        regions: &regions,
        transport: &transport,
        session: &session,
        get_projects: &get_projects,
        deadline_at,
        plan_now,
        is_summary_now,
        outputs: &outputs,
    });

    // Run all planned services concurrently with hard-stop backstop.
    let runs_meta = execute_planned_openstack_runs(plan.planned, budget_in_ms).await;

    if let Some(renewal_err) = session.get_renewal_failure() {
        record_openstack_top_level_error(&mut report, &renewal_err, &error_ctx);
        report.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;
        return report;
    }

    let final_inventories: Vec<OpenStackInventoryByService> = outputs
        .inventories
        .iter()
        .map(|m| m.lock().clone())
        .collect();

    // Remember capacity facts for next collection's allocation candidates.
    for (idx, region_name) in regions.iter().enumerate() {
        remember_openstack_capacity_facts(
            &deps.memory,
            &credential_key,
            region_name,
            final_inventories[idx].compute.as_ref(),
            deps.clock.now_ms(),
        );
    }

    let mut summaries = plan.summaries;
    let mut readings = plan.readings;
    let outcomes = collect_openstack_run_outcomes(
        OpenStackRunOutcomeInputs {
            deps,
            credential_key: &credential_key,
            plan_now,
            regions: &regions,
            missing: &missing,
            runs_meta,
            identity_run: plan.identity_run,
            final_inventories: &final_inventories,
        },
        &mut summaries,
        &mut readings,
    );

    let max_payload_bytes = deps
        .max_payload_bytes
        .unwrap_or(OPENSTACK_COLLECTION_MAX_TOTAL_PAYLOAD_BYTES);

    let rolling = build_openstack_rolling_metrics(
        job,
        deps,
        &credential_key,
        &regions,
        &final_inventories,
        &mut readings,
        max_payload_bytes,
    );

    finalize_openstack_report(
        &mut report,
        OpenStackFinalizeInputs {
            job,
            deps,
            credential_key,
            token: &token,
            session: &session,
            regions,
            final_inventories: &final_inventories,
            outputs: &outputs,
            summaries,
            outcomes,
            rolling,
            max_payload_bytes,
            started_at,
        },
    );
    report
}

async fn open_openstack_session(
    auth_url: &str,
    credential: &OpenStackCredential,
    credential_key: &str,
    transport: &Arc<dyn OpenStackTransport>,
    deps: &OpenStackCollectorDeps,
    started_at: i64,
    deadline_at: i64,
) -> Result<Arc<OpenStackKeystoneSession>, OpenStackTransportError> {
    let auth_url_owned = auth_url.to_string();
    let cred_owned = credential.clone();
    let transport_login = Arc::clone(transport);
    let clock_login = Arc::clone(&deps.clock);
    let login_fn: KeystoneLoginFn = Arc::new(move || {
        let auth_url = auth_url_owned.clone();
        let cred = cred_owned.clone();
        let tr = Arc::clone(&transport_login);
        let remaining = (deadline_at - clock_login.now_ms()).max(1) as u64;
        Box::pin(async move {
            keystone_login(
                &auth_url,
                &cred,
                tr.as_ref(),
                &user_agent(),
                Some(KEYSTONE_LOGIN_TIMEOUT_IN_MS.min(remaining)),
            )
            .await
        })
    });

    if let Some(cached) = deps.memory.get_session(credential_key, started_at) {
        Ok(Arc::new(OpenStackKeystoneSession::new(
            cached.token,
            false,
            cached.refused_reads,
            Arc::clone(&login_fn),
        )))
    } else {
        (login_fn)().await.map(|tok| {
            Arc::new(OpenStackKeystoneSession::new(
                tok,
                true,
                HashSet::new(),
                Arc::clone(&login_fn),
            ))
        })
    }
}

async fn execute_planned_openstack_runs(
    planned: Vec<PlannedOpenStackEntry>,
    budget_in_ms: i64,
) -> Vec<(usize, Arc<OpenStackServiceRun>)> {
    let hard_stop = Duration::from_millis((budget_in_ms + HARD_STOP_GRACE_IN_MS).max(1) as u64);
    let mut runs_meta: Vec<(usize, Arc<OpenStackServiceRun>)> = Vec::with_capacity(planned.len());
    let mut futs = Vec::with_capacity(planned.len());
    for entry in planned {
        runs_meta.push((entry.region_idx, Arc::clone(&entry.run)));
        let run = entry.run;
        let work = entry.work;
        futs.push(async move {
            if tokio::time::timeout(hard_stop, work).await.is_err() {
                run.mark_out_of_time(format!(
                    "The collection ran out of time before {} answered.",
                    run.client.describe()
                ));
            }
            run.finish();
        });
    }
    futures::future::join_all(futs).await;
    runs_meta
}

struct OpenStackTopLevelErrorContext<'a> {
    deps: &'a OpenStackCollectorDeps,
    credential_key: &'a str,
    keystone_key: &'a str,
    regions_key: &'a str,
    job_regions: &'a [String],
    host: &'a str,
    port: u16,
}

fn recall_known_openstack_regions(
    deps: &OpenStackCollectorDeps,
    job_regions: &[String],
    regions_key: &str,
) -> Vec<String> {
    if !job_regions.is_empty() {
        job_regions.to_vec()
    } else {
        deps.memory
            .recall::<Vec<String>>(
                regions_key,
                KNOWN_REGIONS_REMEMBERED_FOR_IN_MS,
                deps.clock.now_ms(),
            )
            .unwrap_or_default()
    }
}

fn record_openstack_top_level_error(
    report: &mut OpenStackCollectionReport,
    err: &OpenStackTransportError,
    ctx: &OpenStackTopLevelErrorContext<'_>,
) {
    let classified = classify_openstack_error(err, ctx.host, ctx.port);
    report.status = "Failed".to_string();
    report.error_code = Some(classified.code);
    report.error_message = Some(classified.message.clone());
    if let Some(ref cert) = classified.presented_certificate {
        report.presented_certificate = Some(cert.clone());
    }
    let is_refused = matches!(
        classified.code,
        OpenStackCollectionErrorCode::InvalidCredential
            | OpenStackCollectionErrorCode::WrongProjectScope
    );
    if is_refused
        || matches!(
            classified.code,
            OpenStackCollectionErrorCode::CertificateChanged
                | OpenStackCollectionErrorCode::UntrustedCertificate
        )
    {
        ctx.deps.memory.forget_session(ctx.credential_key);
    }
    if !matches!(
        classified.code,
        OpenStackCollectionErrorCode::RegionNotFound | OpenStackCollectionErrorCode::NoCatalog
    ) {
        ctx.deps
            .memory
            .backoff
            .record_failure(OpenStackBackoffFailure {
                key: ctx.keystone_key,
                now_ms: ctx.deps.clock.now_ms(),
                random: ctx.deps.clock.random(),
                base_in_ms: if is_refused {
                    REFUSED_CREDENTIAL_BACKOFF_BASE_IN_MS
                } else {
                    BACKOFF_BASE_IN_MS
                },
                max_in_ms: if is_refused {
                    MAX_REFUSED_CREDENTIAL_BACKOFF_IN_MS
                } else {
                    MAX_BACKOFF_IN_MS
                },
                code: classified.code,
                message: classified.message,
                presented_certificate: classified.presented_certificate,
            });
    }
    let known = recall_known_openstack_regions(ctx.deps, ctx.job_regions, ctx.regions_key);
    let readings = login_failure_readings(&known, classified.code, ctx.deps.clock.now_ms());
    report.resource_metrics = Some(
        build_openstack_otlp_metrics(&readings, &ctx.deps.scope_version, None).resource_metrics,
    );
}

struct PlannedOpenStackEntry {
    region_idx: usize,
    run: Arc<OpenStackServiceRun>,
    work: Pin<Box<dyn Future<Output = ()> + Send>>,
}

struct OpenStackSharedOutputs {
    inventories: Arc<Vec<Mutex<OpenStackInventoryByService>>>,
    compute_microversions: Arc<Mutex<BTreeMap<String, String>>>,
    instance_read_modes: Arc<Mutex<BTreeMap<String, String>>>,
}

struct OpenStackPlanInputs<'a> {
    job: &'a OpenStackCollectionJob,
    deps: &'a OpenStackCollectorDeps,
    auth_url: &'a str,
    credential_key: &'a str,
    token: &'a OpenStackToken,
    regions: &'a [String],
    transport: &'a Arc<dyn OpenStackTransport>,
    session: &'a Arc<OpenStackKeystoneSession>,
    get_projects: &'a GetProjectsFn,
    deadline_at: i64,
    plan_now: i64,
    is_summary_now: bool,
    outputs: &'a OpenStackSharedOutputs,
}

struct OpenStackPlanState {
    summaries: Vec<OpenStackServiceSummary>,
    readings: Vec<OpenStackServiceReading>,
    planned: Vec<PlannedOpenStackEntry>,
    identity_run: Option<Arc<OpenStackServiceRun>>,
}

/// The regions that the CloudKitty of `region_name` is for, where it is this region's run that
/// asks what it rated: the first by name of those the collection reads. So one that the catalog
/// lists for several regions is always read, and counted, for the same one.
fn regions_rated_for(inputs: &OpenStackPlanInputs<'_>, region_name: &str) -> Option<Vec<String>> {
    let regions = get_openstack_regions_sharing_service(
        &inputs.token.catalog,
        OpenStackServiceType::Rating,
        region_name,
        &inputs.job.endpoint_interface,
    );
    let first = regions.iter().find(|name| inputs.regions.contains(name));
    if first.is_some_and(|first| first == region_name) {
        return Some(regions);
    }
    None
}

fn dispatch_openstack_service_collect(
    service: OpenStackServiceType,
    region_idx: usize,
    region_name: String,
    ctx: OpenStackCollectorContext,
    rated_for: Option<Vec<String>>,
    outputs: &OpenStackSharedOutputs,
) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    let invs_ref = Arc::clone(&outputs.inventories);
    let cmv_ref = Arc::clone(&outputs.compute_microversions);
    let irm_ref = Arc::clone(&outputs.instance_read_modes);
    Box::pin(async move {
        match service {
            OpenStackServiceType::Identity => {
                let mut inv = OpenStackIdentityInventory::default();
                collect_identity(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().identity = Some(inv);
            }
            OpenStackServiceType::Compute => {
                let mut inv = OpenStackComputeInventory::default();
                let mode = collect_compute(&ctx, &mut inv).await;
                if let Some(ref mv) = inv.microversion {
                    cmv_ref.lock().insert(region_name.clone(), mv.clone());
                }
                if let Some(m) = mode {
                    irm_ref.lock().insert(region_name, m.as_str().to_string());
                }
                invs_ref[region_idx].lock().compute = Some(inv);
            }
            OpenStackServiceType::Placement => {
                let mut inv = OpenStackPlacementInventory::default();
                collect_placement(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().placement = Some(inv);
            }
            OpenStackServiceType::Network => {
                let mut inv = OpenStackNetworkInventory::default();
                collect_network(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().network = Some(inv);
            }
            OpenStackServiceType::Volume => {
                let mut inv = OpenStackVolumeInventory::default();
                collect_volume(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().volume = Some(inv);
            }
            OpenStackServiceType::Image => {
                let mut inv = OpenStackImageInventory::default();
                collect_image(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().image = Some(inv);
            }
            OpenStackServiceType::BareMetal => {
                let mut inv = OpenStackBareMetalInventory::default();
                collect_bare_metal(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().baremetal = Some(inv);
            }
            OpenStackServiceType::Orchestration => {
                let mut inv = OpenStackOrchestrationInventory::default();
                collect_orchestration(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().orchestration = Some(inv);
            }
            OpenStackServiceType::ContainerInfra => {
                let mut inv = OpenStackContainerInfraInventory::default();
                collect_container_infra(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().container_infra = Some(inv);
            }
            OpenStackServiceType::SharedFileSystems => {
                let mut inv = OpenStackSharedFileSystemsInventory::default();
                collect_shared_file_systems(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().sharev2 = Some(inv);
            }
            OpenStackServiceType::LoadBalancer => {
                let mut inv = OpenStackLoadBalancerInventory::default();
                collect_load_balancer(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().load_balancer = Some(inv);
            }
            OpenStackServiceType::Database => {
                let mut inv = OpenStackDatabaseInventory::default();
                collect_database(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().database = Some(inv);
            }
            OpenStackServiceType::KeyManager => {
                let mut inv = OpenStackKeyManagerInventory::default();
                collect_key_manager(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().key_manager = Some(inv);
            }
            OpenStackServiceType::ObjectStore => {
                let mut inv = OpenStackObjectStoreInventory::default();
                collect_object_store(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().object_store = Some(inv);
            }
            OpenStackServiceType::Metric => {
                let mut inv = OpenStackMetricInventory::default();
                collect_metric(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().gnocchi = Some(inv);
            }
            OpenStackServiceType::Dns => {
                let mut inv = OpenStackDnsInventory::default();
                collect_dns(&ctx, &mut inv).await;
                invs_ref[region_idx].lock().dns = Some(inv);
            }
            OpenStackServiceType::Rating => {
                let mut inv = OpenStackRatingInventory::default();
                collect_rating(&ctx, rated_for, &mut inv).await;
                invs_ref[region_idx].lock().rating = Some(inv);
            }
        }
    })
}

fn plan_openstack_service_runs(inputs: &OpenStackPlanInputs<'_>) -> OpenStackPlanState {
    let mut summaries: Vec<OpenStackServiceSummary> = Vec::new();
    let mut readings: Vec<OpenStackServiceReading> = Vec::new();
    let mut planned: Vec<PlannedOpenStackEntry> = Vec::new();
    let mut identity_planned = false;
    let mut identity_run: Option<Arc<OpenStackServiceRun>> = None;

    for (region_idx, region_name) in inputs.regions.iter().enumerate() {
        for service in SERVICES_IN_ORDER {
            if service == OpenStackServiceType::Identity && identity_planned {
                continue;
            }

            let cadence_key = if service == OpenStackServiceType::Identity {
                format!("{}/identity/cadence", inputs.credential_key)
            } else {
                format!(
                    "{}/{region_name}/{}/cadence",
                    inputs.credential_key,
                    service.as_str()
                )
            };

            if service.is_slow()
                && inputs
                    .deps
                    .memory
                    .recall::<bool>(
                        &cadence_key,
                        get_slow_service_interval_in_ms(inputs.job.collection_interval_in_minutes),
                        inputs.plan_now,
                    )
                    .is_some()
            {
                summaries.push(OpenStackServiceSummary {
                    service,
                    region_name: region_name.clone(),
                    outcome: OpenStackServiceOutcome::NotDue.as_str().to_string(),
                    error_code: None,
                    error_message: None,
                    backing_off_until: None,
                    duration_in_ms: 0,
                    request_count: 0,
                    slowest_answer_in_ms: None,
                    paused_for_in_ms: None,
                });
                if service == OpenStackServiceType::Identity {
                    identity_planned = true;
                }
                continue;
            }

            let catalog_url = if service == OpenStackServiceType::Identity {
                Some(format!("{}/v3", inputs.auth_url.trim_end_matches('/')))
            } else {
                find_openstack_endpoint(
                    &inputs.token.catalog,
                    service,
                    region_name,
                    &inputs.job.endpoint_interface,
                )
            };

            let Some(catalog_url) = catalog_url else {
                if !service.is_optional() {
                    summaries.push(OpenStackServiceSummary {
                        service,
                        region_name: region_name.clone(),
                        outcome: OpenStackServiceOutcome::NotDeployed.as_str().to_string(),
                        error_code: None,
                        error_message: None,
                        backing_off_until: None,
                        duration_in_ms: 0,
                        request_count: 0,
                        slowest_answer_in_ms: None,
                        paused_for_in_ms: None,
                    });
                }
                readings.push(OpenStackServiceReading {
                    service,
                    region_name: region_name.clone(),
                    inventory: None,
                    api_up: None,
                    answered: true,
                    observed_at_ms: inputs.plan_now,
                    duration_in_ms: 0,
                    refresh_cycle_in_minutes: None,
                    does_not_vouch_for_rows: false,
                });
                continue;
            };

            if let Some(refusal) = get_catalog_url_refusal(&catalog_url) {
                let code = match refusal.code {
                    "insecure" => OpenStackCollectionErrorCode::InsecureEndpoint,
                    "forbidden" => OpenStackCollectionErrorCode::AddressNotAllowed,
                    _ => OpenStackCollectionErrorCode::InvalidAddress,
                };
                summaries.push(OpenStackServiceSummary {
                    service,
                    region_name: region_name.clone(),
                    outcome: OpenStackServiceOutcome::Failed.as_str().to_string(),
                    error_code: Some(code),
                    error_message: Some(format!(
                        "{} in {region_name}: {}",
                        service.title(),
                        refusal.message
                    )),
                    backing_off_until: None,
                    duration_in_ms: 0,
                    request_count: 0,
                    slowest_answer_in_ms: None,
                    paused_for_in_ms: None,
                });
                readings.push(OpenStackServiceReading {
                    service,
                    region_name: region_name.clone(),
                    inventory: None,
                    api_up: None,
                    answered: false,
                    observed_at_ms: inputs.plan_now,
                    duration_in_ms: 0,
                    refresh_cycle_in_minutes: None,
                    does_not_vouch_for_rows: false,
                });
                continue;
            }

            let backoff_key = if service == OpenStackServiceType::Identity {
                format!("{}/identity", inputs.credential_key)
            } else {
                format!(
                    "{}/{region_name}/{}",
                    inputs.credential_key,
                    service.as_str()
                )
            };

            if let Some(held) = inputs
                .deps
                .memory
                .backoff
                .check(&backoff_key, inputs.plan_now)
            {
                summaries.push(OpenStackServiceSummary {
                    service,
                    region_name: region_name.clone(),
                    outcome: OpenStackServiceOutcome::BackingOff.as_str().to_string(),
                    error_code: Some(held.code),
                    error_message: Some(held.message),
                    backing_off_until: Some(iso_ms(held.next_try_at)),
                    duration_in_ms: 0,
                    request_count: 0,
                    slowest_answer_in_ms: None,
                    paused_for_in_ms: None,
                });
                readings.push(OpenStackServiceReading {
                    service,
                    region_name: region_name.clone(),
                    inventory: None,
                    api_up: Some(false),
                    answered: false,
                    observed_at_ms: inputs.plan_now,
                    duration_in_ms: 0,
                    refresh_cycle_in_minutes: None,
                    does_not_vouch_for_rows: false,
                });
                continue;
            }

            let usual_answer = inputs.deps.memory.recall::<f64>(
                &format!("{backoff_key}/usual-answer"),
                USUAL_ANSWER_REMEMBERED_FOR_IN_MS,
                inputs.plan_now,
            );
            let base_url = if service == OpenStackServiceType::Identity {
                catalog_url
            } else {
                to_openstack_service_base_url(service, &catalog_url)
            };
            let client = Arc::new(OpenStackServiceClient::new(OpenStackServiceClientOptions {
                service,
                region_name: region_name.clone(),
                base_url,
                transport: Arc::clone(inputs.transport),
                clock: Arc::clone(&inputs.deps.clock),
                deadline_at: inputs.deadline_at,
                session: Arc::clone(inputs.session),
                user_agent: user_agent(),
                request_timeout_in_ms: Some(
                    inputs
                        .deps
                        .request_timeout_in_ms
                        .unwrap_or(OPENSTACK_REQUEST_TIMEOUT_IN_MS),
                ),
                headers: BTreeMap::new(),
                page_size: inputs.deps.page_size,
                usual_answer_in_ms: usual_answer,
            }));
            let run = Arc::new(OpenStackServiceRun::new(
                service,
                region_name.clone(),
                client,
            ));
            let ctx = OpenStackCollectorContext {
                run: Arc::clone(&run),
                session: Arc::clone(inputs.session),
                memory: Arc::clone(&inputs.deps.memory),
                memory_key: inputs.credential_key.to_string(),
                options: inputs.job.options.clone(),
                is_summary_mode: inputs.is_summary_now,
                get_projects: Arc::clone(inputs.get_projects),
            };

            if service == OpenStackServiceType::Identity {
                identity_planned = true;
                identity_run = Some(Arc::clone(&run));
            }

            let rated_for = if service == OpenStackServiceType::Rating {
                regions_rated_for(inputs, region_name)
            } else {
                None
            };
            let work = dispatch_openstack_service_collect(
                service,
                region_idx,
                region_name.clone(),
                ctx,
                rated_for,
                inputs.outputs,
            );

            planned.push(PlannedOpenStackEntry {
                region_idx,
                run,
                work,
            });
        }
    }

    OpenStackPlanState {
        summaries,
        readings,
        planned,
        identity_run,
    }
}

struct OpenStackRunOutcomes {
    warnings: Vec<String>,
    request_count: usize,
    first_failure: Option<ClassifiedOpenStackError>,
}

struct OpenStackRunOutcomeInputs<'a> {
    deps: &'a OpenStackCollectorDeps,
    credential_key: &'a str,
    plan_now: i64,
    regions: &'a [String],
    missing: &'a [String],
    runs_meta: Vec<(usize, Arc<OpenStackServiceRun>)>,
    identity_run: Option<Arc<OpenStackServiceRun>>,
    final_inventories: &'a [OpenStackInventoryByService],
}

fn collect_openstack_run_outcomes(
    inputs: OpenStackRunOutcomeInputs<'_>,
    summaries: &mut Vec<OpenStackServiceSummary>,
    readings: &mut Vec<OpenStackServiceReading>,
) -> OpenStackRunOutcomes {
    let deps = inputs.deps;
    let credential_key = inputs.credential_key;
    let plan_now = inputs.plan_now;
    let regions = inputs.regions;
    let missing = inputs.missing;
    let runs_meta = inputs.runs_meta;
    let identity_run = inputs.identity_run;
    let final_inventories = inputs.final_inventories;
    let mut warnings: Vec<String> = Vec::new();
    let mut request_count = 0usize;
    let mut first_failure: Option<ClassifiedOpenStackError> = None;

    for (region_idx, run) in runs_meta {
        let mut summary = summarize_run(&run);
        request_count += run.client.request_count();
        warnings.extend(run.warnings());
        if first_failure.is_none() {
            first_failure = run.first_failure();
        }

        let backoff_key = if run.service == OpenStackServiceType::Identity {
            format!("{credential_key}/identity")
        } else {
            format!(
                "{credential_key}/{}/{}",
                run.region_name,
                run.service.as_str()
            )
        };

        if let Some(avg) = run.client.average_answer_in_ms() {
            let now_ms = deps.clock.now_ms();
            let usual = deps.memory.recall::<f64>(
                &format!("{backoff_key}/usual-answer"),
                USUAL_ANSWER_REMEMBERED_FOR_IN_MS,
                now_ms,
            );
            let next_usual = match usual {
                Some(u) => u + (avg - u) * USUAL_ANSWER_WEIGHT,
                None => avg,
            };
            deps.memory
                .remember(format!("{backoff_key}/usual-answer"), next_usual, now_ms);
        }

        if run.must_back_off() {
            let ff = run.first_failure();
            let held = deps.memory.backoff.record_failure(OpenStackBackoffFailure {
                key: &backoff_key,
                now_ms: deps.clock.now_ms(),
                random: deps.clock.random(),
                base_in_ms: BACKOFF_BASE_IN_MS,
                max_in_ms: MAX_BACKOFF_IN_MS,
                code: ff
                    .as_ref()
                    .map_or(OpenStackCollectionErrorCode::ApiError, |f| f.code),
                message: ff.as_ref().map_or_else(
                    || {
                        format!(
                            "{} answered nothing the probe could use.",
                            run.client.describe()
                        )
                    },
                    |f| f.message.clone(),
                ),
                presented_certificate: ff.and_then(|f| f.presented_certificate),
            });
            summary.backing_off_until = Some(iso_ms(held.next_try_at));
        } else {
            deps.memory.backoff.record_success(&backoff_key);
        }

        if run.service.is_slow() && !run.must_back_off() && run.is_api_up() {
            let cadence_key = if run.service == OpenStackServiceType::Identity {
                format!("{credential_key}/identity/cadence")
            } else {
                format!(
                    "{credential_key}/{}/{}/cadence",
                    run.region_name,
                    run.service.as_str()
                )
            };
            deps.memory.remember(cadence_key, true, plan_now);
        }

        summaries.push(summary);

        if run.service == OpenStackServiceType::Identity {
            continue;
        }

        let inv_enum = extract_service_inventory(&final_inventories[region_idx], run.service);
        readings.push(OpenStackServiceReading {
            service: run.service,
            region_name: run.region_name.clone(),
            inventory: inv_enum,
            api_up: Some(run.is_api_up()),
            answered: run.is_answered(),
            observed_at_ms: deps.clock.now_ms(),
            duration_in_ms: run.duration_in_ms(),
            refresh_cycle_in_minutes: None,
            does_not_vouch_for_rows: false,
        });
    }

    if let Some(id_run) = identity_run {
        let id_inv = final_inventories
            .first()
            .and_then(|b| b.identity.clone())
            .map(OpenStackServiceInventory::Identity);
        for rn in regions {
            readings.push(OpenStackServiceReading {
                service: OpenStackServiceType::Identity,
                region_name: rn.clone(),
                inventory: id_inv.clone(),
                api_up: Some(id_run.is_api_up()),
                answered: id_run.is_answered(),
                observed_at_ms: deps.clock.now_ms(),
                duration_in_ms: id_run.duration_in_ms(),
                refresh_cycle_in_minutes: None,
                does_not_vouch_for_rows: false,
            });
        }
    }

    if !missing.is_empty() {
        warnings.insert(
            0,
            format!(
                "The catalog has no region named {}, so it was left out.",
                missing.join(", ")
            ),
        );
    }

    OpenStackRunOutcomes {
        warnings,
        request_count,
        first_failure,
    }
}

struct OpenStackRollingBuild {
    /// What goes: of a collection that is too large, only which APIs answered.
    built: OpenStackOtlpBuildResult,
    is_summary: bool,
    is_too_large: bool,
    /// How much the whole of it is.
    payload_bytes: usize,
    refresh_cycle_in_minutes: Option<u64>,
    first_cycle_ends_at: Option<String>,
}

fn build_openstack_rolling_metrics(
    job: &OpenStackCollectionJob,
    deps: &OpenStackCollectorDeps,
    credential_key: &str,
    regions: &[String],
    final_inventories: &[OpenStackInventoryByService],
    readings: &mut [OpenStackServiceReading],
    max_payload_bytes: usize,
) -> OpenStackRollingBuild {
    let rolling_now = deps.clock.now_ms();
    let lists = rolling_lists(regions, final_inventories);
    let rolling_dps: usize = lists.iter().map(|(_, points)| points).sum();
    let estimated_bytes = rolling_dps.saturating_mul(OPENSTACK_ROLLING_BYTES_PER_DATAPOINT);
    let interval_ms = (job.collection_interval_in_minutes as i64) * 60_000;
    let rolling_key = format!("{credential_key}/rolling-send");
    let remembered_rolling = deps.memory.recall::<OpenStackRollingState>(
        &rolling_key,
        KNOWN_REGIONS_REMEMBERED_FOR_IN_MS,
        rolling_now,
    );

    let is_summary = is_summary_mode_for_regions(job, deps, credential_key, regions);
    let mut use_no_per_part = false;
    let mut refresh_cycle_in_minutes: Option<u64> = None;
    let mut first_cycle_ends_at: Option<String> = None;
    let mut rolling_state: Option<OpenStackRollingState> = None;
    let vouches_for_rows: bool;

    if !is_summary {
        if estimated_bytes > max_payload_bytes {
            use_no_per_part = true;
        }
        if let Some(mut rem) = remembered_rolling {
            stop_openstack_rolling_cycle(&mut rem, rolling_now, interval_ms);
            vouches_for_rows = !use_no_per_part && gets_to_vouch_for_rows(Some(&rem), rolling_now);
            deps.memory.remember(rolling_key.clone(), rem, rolling_now);
        } else {
            vouches_for_rows = !use_no_per_part;
        }
    } else {
        let mut rstate = remembered_rolling.unwrap_or_default();
        let wanted_turns = get_openstack_rolling_turns(
            rstate.count_lists(lists, rolling_now),
            deps.rolling_bytes_per_collection,
        );
        let turns_before = rstate.turns;
        let turns = if wanted_turns >= turns_before || wanted_turns * 2 < turns_before {
            wanted_turns
        } else {
            turns_before
        };
        start_openstack_rolling_cycle(&mut rstate, rolling_now, turns, interval_ms);
        refresh_cycle_in_minutes = Some((turns as u64) * job.collection_interval_in_minutes);
        vouches_for_rows = gets_to_vouch_for_rows(Some(&rstate), rolling_now);
        if rolling_now < rstate.first_cycle_ends_at {
            first_cycle_ends_at = Some(iso_ms(rstate.first_cycle_ends_at));
        }
        rolling_state = Some(rstate);
    }

    for reading in readings.iter_mut() {
        reading.refresh_cycle_in_minutes = refresh_cycle_in_minutes;
        reading.does_not_vouch_for_rows = !vouches_for_rows;
    }

    let mut built = if let Some(rstate) = &mut rolling_state {
        let kept: HashSet<String> = job.options.kept_project_ids.iter().cloned().collect();
        let mut gate = OpenStackRollingSend::new(rstate, rolling_now, kept);
        build_openstack_otlp_metrics(readings, &deps.scope_version, Some(&mut gate))
    } else if use_no_per_part {
        let mut gate = NoPerPartSeriesGate;
        let mut built =
            build_openstack_otlp_metrics(readings, &deps.scope_version, Some(&mut gate));
        // It is refused, and the card's numbers are of the whole.
        built.datapoint_count += built.held_back_count;
        built
    } else {
        build_openstack_otlp_metrics(readings, &deps.scope_version, None)
    };

    let mut payload_bytes = get_openstack_metrics_size_in_bytes(&built.resource_metrics);
    if use_no_per_part {
        payload_bytes = payload_bytes.max(estimated_bytes);
    }
    let is_too_large = payload_bytes > max_payload_bytes;
    if is_too_large {
        // None of the rows goes, and none of them is gone.
        for reading in readings.iter_mut() {
            reading.does_not_vouch_for_rows = true;
        }
        if let Some(rstate) = &mut rolling_state {
            openstack_rolling_turn_was_not_sent(rstate, rolling_now);
        }
        let mut gate = AvailabilityOnlyGate;
        built.resource_metrics =
            build_openstack_otlp_metrics(readings, &deps.scope_version, Some(&mut gate))
                .resource_metrics;
    }
    if let Some(rstate) = rolling_state {
        deps.memory.remember(rolling_key, rstate, rolling_now);
    }

    OpenStackRollingBuild {
        built,
        is_summary,
        is_too_large,
        payload_bytes,
        refresh_cycle_in_minutes,
        first_cycle_ends_at,
    }
}

struct OpenStackFinalizeInputs<'a> {
    job: &'a OpenStackCollectionJob,
    deps: &'a OpenStackCollectorDeps,
    credential_key: String,
    token: &'a OpenStackToken,
    session: &'a OpenStackKeystoneSession,
    regions: Vec<String>,
    final_inventories: &'a [OpenStackInventoryByService],
    outputs: &'a OpenStackSharedOutputs,
    summaries: Vec<OpenStackServiceSummary>,
    outcomes: OpenStackRunOutcomes,
    rolling: OpenStackRollingBuild,
    max_payload_bytes: usize,
    started_at: i64,
}

fn finalize_openstack_report(
    report: &mut OpenStackCollectionReport,
    mut inputs: OpenStackFinalizeInputs<'_>,
) {
    let by_region_notifs: Vec<(String, Vec<Value>)> = inputs
        .regions
        .iter()
        .enumerate()
        .map(|(idx, rn)| {
            let notifs = inputs.final_inventories[idx]
                .compute
                .as_ref()
                .and_then(|c| c.instance_action_notifications.clone())
                .unwrap_or_default();
            (rn.clone(), notifs)
        })
        .collect();
    let action_logs = build_openstack_instance_action_logs(
        &by_region_notifs,
        &inputs.deps.scope_version,
        inputs.deps.clock.now_ms(),
    );
    if !action_logs.is_empty() {
        report.resource_logs = Some(action_logs);
    }

    let mut hypervisor_count = 0usize;
    let mut instance_count = 0usize;
    let mut network_count = 0usize;
    let mut volume_count = 0usize;
    let mut project_count = 0usize;
    for inv in inputs.final_inventories {
        hypervisor_count += inv
            .compute
            .as_ref()
            .and_then(|c| c.hypervisors.as_ref())
            .map_or(0, Vec::len);
        instance_count += inv
            .compute
            .as_ref()
            .and_then(|c| c.servers.as_ref())
            .map_or(0, Vec::len);
        network_count += inv
            .network
            .as_ref()
            .and_then(|n| n.networks.as_ref())
            .map_or(0, Vec::len);
        volume_count += inv
            .volume
            .as_ref()
            .and_then(|v| v.volumes.as_ref())
            .map_or(0, Vec::len);
        project_count = project_count.max(
            inv.identity
                .as_ref()
                .and_then(|i| i.projects.as_ref())
                .map_or(0, Vec::len),
        );
    }

    inputs.outcomes.warnings.truncate(MAX_SUMMARY_WARNINGS);
    report.summary = Some(OpenStackCollectionSummary {
        credential_kind: inputs.job.credential.kind().to_string(),
        project_name: inputs.token.project_name.clone(),
        role_names: inputs.token.role_names.clone(),
        compute_microversions: inputs.outputs.compute_microversions.lock().clone(),
        instance_read_modes: inputs.outputs.instance_read_modes.lock().clone(),
        region_names: inputs.regions,
        services: inputs.summaries.clone(),
        hypervisor_count,
        instance_count,
        network_count,
        volume_count,
        project_count,
        resource_count: inputs.rolling.built.resource_count,
        datapoint_count: inputs.rolling.built.datapoint_count,
        request_count: inputs.outcomes.request_count,
        is_summary_mode: inputs.rolling.is_summary.then_some(true),
        refresh_cycle_in_minutes: if inputs.rolling.is_summary {
            inputs.rolling.refresh_cycle_in_minutes
        } else {
            None
        },
        first_cycle_ends_at: if inputs.rolling.is_summary {
            inputs.rolling.first_cycle_ends_at
        } else {
            None
        },
        warnings: inputs.outcomes.warnings,
    });

    inputs.deps.memory.set_session(
        inputs.credential_key,
        inputs.session.get_token(),
        inputs.session.get_refused_reads(),
        inputs.deps.clock.now_ms(),
    );

    report.resource_metrics = Some(inputs.rolling.built.resource_metrics);
    if inputs.rolling.is_too_large {
        report.status = "Failed".to_string();
        report.error_code = Some(OpenStackCollectionErrorCode::PayloadTooLarge);
        report.error_message = Some(format!(
            "This cloud's collection is {} of metrics, more than the {} a probe sends for one collection. Use the OpenStack agent for this cloud, or let its instances keep counts rather than a series each.",
            format_size(inputs.rolling.payload_bytes),
            format_size(inputs.max_payload_bytes)
        ));
    } else {
        apply_collection_outcome(
            report,
            &inputs.summaries,
            inputs.outcomes.first_failure.as_ref(),
        );
    }

    report.duration_in_ms = (inputs.deps.clock.now_ms() - inputs.started_at).max(0) as u64;
}

fn extract_service_inventory(
    inv: &OpenStackInventoryByService,
    service: OpenStackServiceType,
) -> Option<OpenStackServiceInventory> {
    match service {
        OpenStackServiceType::Identity => inv
            .identity
            .clone()
            .map(OpenStackServiceInventory::Identity),
        OpenStackServiceType::Compute => {
            inv.compute.clone().map(OpenStackServiceInventory::Compute)
        }
        OpenStackServiceType::Placement => inv
            .placement
            .clone()
            .map(OpenStackServiceInventory::Placement),
        OpenStackServiceType::Network => {
            inv.network.clone().map(OpenStackServiceInventory::Network)
        }
        OpenStackServiceType::Volume => inv.volume.clone().map(OpenStackServiceInventory::Volume),
        OpenStackServiceType::Image => inv.image.clone().map(OpenStackServiceInventory::Image),
        OpenStackServiceType::BareMetal => inv
            .baremetal
            .clone()
            .map(OpenStackServiceInventory::BareMetal),
        OpenStackServiceType::Orchestration => inv
            .orchestration
            .clone()
            .map(OpenStackServiceInventory::Orchestration),
        OpenStackServiceType::ContainerInfra => inv
            .container_infra
            .clone()
            .map(OpenStackServiceInventory::ContainerInfra),
        OpenStackServiceType::Rating => inv.rating.clone().map(OpenStackServiceInventory::Rating),
        OpenStackServiceType::SharedFileSystems => inv
            .sharev2
            .clone()
            .map(OpenStackServiceInventory::SharedFileSystems),
        OpenStackServiceType::LoadBalancer => inv
            .load_balancer
            .clone()
            .map(OpenStackServiceInventory::LoadBalancer),
        OpenStackServiceType::Database => inv
            .database
            .clone()
            .map(OpenStackServiceInventory::Database),
        OpenStackServiceType::KeyManager => inv
            .key_manager
            .clone()
            .map(OpenStackServiceInventory::KeyManager),
        OpenStackServiceType::ObjectStore => inv
            .object_store
            .clone()
            .map(OpenStackServiceInventory::ObjectStore),
        OpenStackServiceType::Metric => inv.gnocchi.clone().map(OpenStackServiceInventory::Metric),
        OpenStackServiceType::Dns => inv.dns.clone().map(OpenStackServiceInventory::Dns),
    }
}
