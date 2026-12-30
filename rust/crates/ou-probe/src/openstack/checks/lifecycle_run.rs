//! OpenStack synthetic lifecycle check execution (`OpenStackLifecycleCheck.ts`).

use super::lifecycle_cloud::*;
use super::*;

// =========================================================================
// Lifecycle Check (`OpenStackLifecycleCheck.ts`)
// =========================================================================

pub(super) const SERVER_ACTIVE_TIMEOUT_IN_MS: i64 = 10 * 60_000;
pub(super) const PING_TIMEOUT_IN_MS: i64 = 5 * 60_000;
pub(super) const VOLUME_AVAILABLE_TIMEOUT_IN_MS: i64 = 5 * 60_000;
pub(super) const VOLUME_ATTACH_TIMEOUT_IN_MS: i64 = 5 * 60_000;
pub(super) const VOLUME_DETACH_TIMEOUT_IN_MS: i64 = 3 * 60_000;
pub(super) const VOLUME_DELETE_TIMEOUT_IN_MS: i64 = 3 * 60_000;
pub(super) const SERVER_DELETE_TIMEOUT_IN_MS: i64 = 5 * 60_000;
pub(super) const SECURITY_GROUP_DELETE_TIMEOUT_IN_MS: i64 = 2 * 60_000;
pub(super) const CLEANUP_RESERVE_IN_MS: i64 = 5 * 60_000;
pub(super) const MINIMUM_CLEANUP_WAIT_IN_MS: i64 = 60_000;
pub(super) const PING_ATTEMPT_TIMEOUT_IN_MS: u64 = 3_000;
pub(super) const PING_RETRY_DELAY_IN_MS: u64 = 5_000;
pub(super) const LIFECYCLE_KEYSTONE_TIMEOUT_IN_MS: u64 = 30_000;
pub(super) const LIFECYCLE_REGIONS_AT_A_TIME: usize = 4;
pub(super) const POLL_DELAYS_IN_MS: [u64; 6] = [1_000, 2_000, 2_000, 3_000, 3_000, 5_000];
pub(super) const POLL_DELAY_AFTERWARDS_IN_MS: u64 = 10_000;
pub(super) const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

pub fn get_openstack_lifecycle_run_budget_in_ms(interval_in_minutes: u64) -> i64 {
    let mins = interval_in_minutes.max(MIN_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES) as i64;
    ((mins * 60_000 * 9) / 10).min(40 * 60_000)
}

pub(super) fn lifecycle_budget_ms(interval_in_minutes: u64) -> i64 {
    get_openstack_lifecycle_run_budget_in_ms(interval_in_minutes)
}

pub fn get_openstack_janitor_age_in_ms(interval_in_minutes: u64) -> i64 {
    let mins = interval_in_minutes.max(MIN_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES) as i64;
    mins * 2 * 60_000
}

pub(super) fn poll_delay_ms(attempt: usize) -> u64 {
    POLL_DELAYS_IN_MS
        .get(attempt)
        .copied()
        .unwrap_or(POLL_DELAY_AFTERWARDS_IN_MS)
}

pub(super) fn describe_wait(ms: i64) -> String {
    let mins = (ms as f64 / 60_000.0).round() as i64;
    if mins >= 2 {
        format!("{mins} minutes")
    } else {
        format!("{} seconds", (ms as f64 / 1000.0).round() as i64)
    }
}

pub(super) fn describe_others(count: usize, what: &str) -> String {
    if count == 1 {
        format!("1 {what}")
    } else {
        format!("{count} {what}s")
    }
}

pub(super) fn step_phase(step: &str) -> &'static str {
    match step {
        "token" | "credential_check" => "credential",
        "prepare" | "server_create" | "server_active" => "boot",
        "security_group_create" | "floating_ip_create" | "ping" => "floating_ip",
        "volume_create" | "volume_attach" => "volume",
        _ => "cleanup",
    }
}

pub(super) fn step_source(step: &str) -> &'static str {
    match step {
        "server_create" | "server_active" | "server_delete" | "volume_attach" | "volume_detach"
        | "credential_check" | "prepare" | "janitor" => "nova",
        "volume_create" | "volume_delete" => "cinder",
        "token" => "keystone",
        "ping" => "probe",
        _ => "neutron",
    }
}

pub(super) fn read_server_fault(server: &Value) -> OpenStackCheckFault {
    let fault = server.get("fault").and_then(Value::as_object);
    let msg = fault
        .and_then(|f| f.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Nova says the server is in ERROR, and gave no fault.");
    let code = fault
        .and_then(|f| json_to_f64(f.get("code")))
        .filter(|c| *c > 0.0)
        .map(|c| c as u16);
    OpenStackCheckFault {
        source: "nova".to_string(),
        code,
        message: bound_fault_message(msg),
    }
}

pub(super) fn num_val(v: Option<&Value>) -> f64 {
    json_to_f64(v).unwrap_or(0.0)
}

pub(super) fn str_val(v: Option<&Value>) -> &str {
    v.and_then(Value::as_str).unwrap_or("")
}

pub(super) fn names_of(rows: &[&Value]) -> String {
    rows.iter()
        .map(|r| {
            let n = str_val(r.get("name"));
            if n.is_empty() {
                str_val(r.get("id"))
            } else {
                n
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn find_by_id_or_name<'a>(
    rows: &'a [Value],
    wanted: &str,
    what: &str,
) -> Result<&'a Value, String> {
    if let Some(by_id) = rows.iter().find(|r| str_val(r.get("id")) == wanted) {
        return Ok(by_id);
    }
    let named: Vec<&Value> = rows
        .iter()
        .filter(|r| str_val(r.get("name")) == wanted)
        .collect();
    match named.len() {
        1 => Ok(named[0]),
        0 => Err(format!("This project can see no {what} called {wanted}.")),
        n => Err(format!(
            "{n} {what}s are called {wanted}. Give this check the one you mean by its ID."
        )),
    }
}

pub(super) fn choose_image(images: &[Value]) -> Option<&Value> {
    let mut by_size: Vec<&Value> = images.iter().collect();
    by_size.sort_by(|a, b| {
        num_val(a.get("size"))
            .total_cmp(&num_val(b.get("size")))
            .then_with(|| str_val(a.get("name")).cmp(str_val(b.get("name"))))
    });
    by_size
        .iter()
        .copied()
        .find(|img| {
            str_val(img.get("name"))
                .to_ascii_lowercase()
                .contains("cirros")
        })
        .or_else(|| by_size.first().copied())
}

pub(super) fn choose_flavor<'a>(flavors: &'a [Value], image: &Value) -> Option<&'a Value> {
    let min_ram = num_val(image.get("min_ram"));
    let min_disk = num_val(image.get("min_disk"))
        .max((num_val(image.get("size")) / GIB).ceil())
        .max(1.0);
    let mut fits: Vec<&Value> = flavors
        .iter()
        .filter(|f| {
            f.get("OS-FLV-DISABLED:disabled").and_then(Value::as_bool) != Some(true)
                && num_val(f.get("ram")) >= min_ram
                && num_val(f.get("disk")) >= min_disk
        })
        .collect();
    fits.sort_by(|a, b| {
        num_val(a.get("ram"))
            .total_cmp(&num_val(b.get("ram")))
            .then_with(|| num_val(a.get("vcpus")).total_cmp(&num_val(b.get("vcpus"))))
            .then_with(|| num_val(a.get("disk")).total_cmp(&num_val(b.get("disk"))))
            .then_with(|| str_val(a.get("name")).cmp(str_val(b.get("name"))))
    });
    fits.first().copied()
}

pub(super) fn is_external_net(net: &Value) -> bool {
    net.get("router:external").and_then(Value::as_bool) == Some(true)
}

pub(super) fn choose_network<'a>(
    networks: &'a [Value],
    project_id: &str,
) -> Result<&'a Value, String> {
    let usable: Vec<&Value> = networks
        .iter()
        .filter(|n| {
            !is_external_net(n)
                && n.get("subnets")
                    .and_then(Value::as_array)
                    .is_some_and(|s| !s.is_empty())
        })
        .collect();
    let own: Vec<&Value> = usable
        .iter()
        .copied()
        .filter(|n| {
            str_val(n.get("project_id")) == project_id || str_val(n.get("tenant_id")) == project_id
        })
        .collect();
    let candidates = if !own.is_empty() { own } else { usable };
    match candidates.len() {
        1 => Ok(candidates[0]),
        0 => Err(
            "This project can see no network with a subnet to plug a server into. Create one in the project, or share one with it.".to_string(),
        ),
        _ => Err(format!(
            "This project can see several networks a server could go on: {}. Name one in the check's settings.",
            names_of(&candidates)
        )),
    }
}

pub(super) struct PreparedRun {
    flavor_id: String,
    image_id: String,
    network_id: String,
    floating_network_id: Option<String>,
    floating_network_error: Option<OpenStackCheckFault>,
}

pub(super) enum WaitPoll {
    Done,
    Pending(Option<String>),
}

pub(super) async fn wait_for_condition<F, Fut>(
    clock: &dyn OpenStackClock,
    auth_url: &str,
    timeout_in_ms: i64,
    source: &str,
    what: &str,
    mut poll: F,
) -> Result<(), LifecycleErr>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<WaitPoll, Result<LifecycleErr, OpenStackTransportError>>>,
{
    let stop_at = clock.now_ms() + timeout_in_ms;
    let mut attempt = 0usize;
    let mut sofar: Option<String> = None;

    loop {
        let last_err = match poll().await {
            Ok(WaitPoll::Done) => return Ok(()),
            Ok(WaitPoll::Pending(note)) => {
                if note.is_some() {
                    sofar = note;
                }
                None
            }
            Err(Ok(final_err)) => return Err(final_err),
            Err(Err(transport_err)) => {
                Some(transport_err_to_fault(&transport_err, auth_url, source))
            }
        };

        let delay = poll_delay_ms(attempt);
        attempt += 1;
        if clock.now_ms() + delay as i64 >= stop_at {
            if let Some(err) = last_err {
                return Err(err);
            }
            let suffix = sofar.map(|s| format!(" {s}")).unwrap_or_default();
            return Err(fault_err(
                source,
                format!("{what} after {}.{suffix}", describe_wait(timeout_in_ms)),
                None,
            ));
        }
        clock.sleep(delay).await;
    }
}

pub(super) struct RegionRun<'a> {
    job: &'a OpenStackLifecycleCheckJob,
    deps: &'a OpenStackCheckDeps,
    cloud: &'a OpenStackLifecycleCloud,
    region_name: String,
    run_id: String,
    started_at: i64,
    project_id: String,
    project_name: Option<String>,
    options: OpenStackLifecycleCheckOptions,
    budget_in_ms: i64,
    steps: Vec<OpenStackLifecycleStepResult>,
    warnings: Vec<String>,
    status: String,
    message: Option<String>,
    janitor: Option<OpenStackLifecycleJanitorResult>,
    leftover_count: usize,
    trace_id: Option<String>,
    security_group: Option<OpenStackOwnedResource>,
    server: Option<OpenStackOwnedResource>,
    floating_ip: Option<OpenStackOwnedResource>,
    volume: Option<OpenStackOwnedResource>,
    is_volume_attached: bool,
}

impl<'a> RegionRun<'a> {
    fn now(&self) -> i64 {
        self.deps.clock.now_ms()
    }

    fn name_of(&self, part: &str) -> Result<String, LifecycleErr> {
        build_openstack_check_name(&self.job.check_key, &self.run_id, part)
            .map_err(|e| fault_err("probe", e, None))
    }

    fn forward_time(&self, wanted: i64) -> i64 {
        let remaining = self.started_at + self.budget_in_ms - CLEANUP_RESERVE_IN_MS - self.now();
        wanted.min(remaining).max(1_000)
    }

    fn cleanup_time(&self, wanted: i64) -> i64 {
        let remaining = self.started_at + self.budget_in_ms - self.now();
        wanted.min(remaining).max(MINIMUM_CLEANUP_WAIT_IN_MS)
    }

    async fn run_step<T, F, Fut>(
        &mut self,
        step_name: &str,
        is_signed: bool,
        work: F,
    ) -> Result<Option<T>, LifecycleErr>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, LifecycleErr>>,
    {
        let step_started = self.now();
        let trace_id = if is_signed {
            self.cloud.begin_trace()
        } else {
            None
        };
        let outcome = work().await;
        self.cloud.end_trace();
        let dur = (self.now() - step_started).max(0) as u64;

        match outcome {
            Ok(val) => {
                self.steps.push(OpenStackLifecycleStepResult {
                    step: step_name.to_string(),
                    status: "Passed".to_string(),
                    duration_in_ms: dur,
                    fault: None,
                    trace_id,
                });
                Ok(Some(val))
            }
            Err(LifecycleErr::Refused(msg)) => Err(LifecycleErr::Refused(msg)),
            Err(LifecycleErr::Fault(f)) => {
                let final_fault = if f.source.is_empty() {
                    OpenStackCheckFault {
                        source: step_source(step_name).to_string(),
                        code: f.code,
                        message: f.message,
                    }
                } else {
                    f
                };
                self.steps.push(OpenStackLifecycleStepResult {
                    step: step_name.to_string(),
                    status: "Failed".to_string(),
                    duration_in_ms: dur,
                    fault: Some(final_fault),
                    trace_id,
                });
                Ok(None)
            }
        }
    }

    async fn execute(mut self, token_step: OpenStackLifecycleStepResult) -> OpenStackLifecycleRun {
        self.steps.push(token_step);
        match self.run_steps().await {
            Ok(()) => {}
            Err(LifecycleErr::Refused(msg)) => {
                self.status = "Refused".to_string();
                self.message = Some(msg);
            }
            Err(LifecycleErr::Fault(fault)) => {
                self.steps.push(OpenStackLifecycleStepResult {
                    step: "prepare".to_string(),
                    status: "Failed".to_string(),
                    duration_in_ms: 0,
                    fault: Some(fault),
                    trace_id: None,
                });
            }
        }
        self.finish()
    }

    async fn run_steps(&mut self) -> Result<(), LifecycleErr> {
        // 1. Behavioral credential check (admin-only reads must return no rows)
        let cloud = self.cloud;
        let cred_ok = self
            .run_step("credential_check", false, || async move {
                let mut reachable: Vec<&str> = Vec::new();
                for read in &ADMIN_ONLY_READS {
                    if cloud.reads_rows(read).await? {
                        reachable.push(read.read);
                    }
                }
                if !reachable.is_empty() {
                    return Err(LifecycleErr::Refused(get_check_reach_refusal(&reachable)));
                }
                Ok(())
            })
            .await?
            .is_some();
        if !cred_ok {
            return Ok(());
        }

        // 2. List owned resources
        let check_key = self.job.check_key.clone();
        let project_id = self.project_id.clone();
        let clock = self.deps.clock.as_ref();
        let Some(found) = self
            .run_step("prepare", false, || {
                list_owned_resources(cloud, &check_key, &project_id, clock)
            })
            .await?
        else {
            return Ok(());
        };

        if found.other_server_count > 0 || found.other_volume_count > 0 {
            let proj_label = self.project_name.as_deref().unwrap_or(&self.project_id);
            self.warnings.push(format!(
                "Project {proj_label} also holds {} and {} this check did not make, so it is not a project of its own. They are not touched, but they share its quota.",
                describe_others(found.other_server_count, "server"),
                describe_others(found.other_volume_count, "volume")
            ));
        }

        // 3. Overlap guard
        if !self.job.is_sweep_only {
            if let Some(young) = found.owned.iter().find(|r| r.age_in_ms < self.budget_in_ms) {
                self.status = "Skipped".to_string();
                self.message = Some(format!(
                    "Skipped: {} is {} old, and a run can take {}, so another run may be going.",
                    young.name,
                    describe_wait(young.age_in_ms.max(0)),
                    describe_wait(self.budget_in_ms)
                ));
                return Ok(());
            }
        }

        // 4. Janitor sweep
        let age_limit = get_openstack_janitor_age_in_ms(self.job.interval_in_minutes);
        let old: Vec<OpenStackOwnedResource> = found
            .owned
            .iter()
            .filter(|r| r.age_in_ms > age_limit)
            .cloned()
            .collect();
        let young_remaining = found.owned.len() - old.len();
        let all_owned = found.owned;
        let janitor_res = Arc::new(Mutex::new(None::<OpenStackLifecycleJanitorResult>));
        let janitor_ref = Arc::clone(&janitor_res);
        let _ = self
            .run_step("janitor", false, || async move {
                let res = remove_owned_resources(cloud, clock, &old, &all_owned).await;
                let first_err = res.errors.first().cloned();
                *janitor_ref.lock() = Some(OpenStackLifecycleJanitorResult {
                    removed: res.removed,
                    remaining_count: res.remaining_count + young_remaining,
                    errors: res.errors,
                });
                if let Some(err) = first_err {
                    return Err(fault_err("probe", err, None));
                }
                Ok(())
            })
            .await?;
        if let Some(jr) = janitor_res.lock().take() {
            for e in &jr.errors {
                self.warnings.push(e.clone());
            }
            self.janitor = Some(jr);
        }

        if self.job.is_sweep_only {
            self.status = "Swept".to_string();
            return Ok(());
        }

        // 5. Prepare flavor / image / networks
        let opts = self.options.clone();
        let pid = self.project_id.clone();
        let prepared = self
            .run_step("prepare", false, || async move {
                let images = cloud.list_images().await?;
                let flavors = cloud.list_flavors().await?;
                let networks = cloud.list_networks().await?;

                let image = if let Some(ref wanted) = opts.image {
                    find_by_id_or_name(&images, wanted, "image")
                        .map_err(|e| fault_err("glance", e, None))?
                } else {
                    choose_image(&images).ok_or_else(|| {
                        fault_err("glance", "This project can see no active image to boot.", None)
                    })?
                };

                let flavor = if let Some(ref wanted) = opts.flavor {
                    find_by_id_or_name(&flavors, wanted, "flavor")
                        .map_err(|e| fault_err("nova", e, None))?
                } else {
                    choose_flavor(&flavors, image).ok_or_else(|| {
                        fault_err(
                            "nova",
                            format!(
                                "This project can use no flavor that fits image {}. Give the project access to a small one, or name one in the check's settings.",
                                str_val(image.get("name"))
                            ),
                            None,
                        )
                    })?
                };

                let network = if let Some(ref wanted) = opts.network {
                    find_by_id_or_name(&networks, wanted, "network")
                        .map_err(|e| fault_err("neutron", e, None))?
                } else {
                    choose_network(&networks, &pid)
                        .map_err(|e| fault_err("neutron", e, None))?
                };

                let mut floating_network_id = None;
                let mut floating_network_error = None;
                if opts.is_floating_ip_enabled {
                    if let Some(ref wanted) = opts.floating_ip_network {
                        match find_by_id_or_name(&networks, wanted, "network") {
                            Ok(net) => {
                                floating_network_id = Some(str_val(net.get("id")).to_string())
                            }
                            Err(e) => {
                                floating_network_error = Some(OpenStackCheckFault {
                                    source: "neutron".to_string(),
                                    code: None,
                                    message: bound_fault_message(&e),
                                })
                            }
                        }
                    } else {
                        let external: Vec<&Value> =
                            networks.iter().filter(|n| is_external_net(n)).collect();
                        if external.len() == 1 {
                            floating_network_id = Some(str_val(external[0].get("id")).to_string());
                        } else {
                            let msg = if external.is_empty() {
                                "This project can see no external network to take a floating IP from.".to_string()
                            } else {
                                format!(
                                    "This project can see several external networks: {}. Name one in the check's settings.",
                                    names_of(&external)
                                )
                            };
                            floating_network_error = Some(OpenStackCheckFault {
                                source: "neutron".to_string(),
                                code: None,
                                message: bound_fault_message(&msg),
                            });
                        }
                    }
                }

                Ok(PreparedRun {
                    flavor_id: str_val(flavor.get("id")).to_string(),
                    image_id: str_val(image.get("id")).to_string(),
                    network_id: str_val(network.get("id")).to_string(),
                    floating_network_id,
                    floating_network_error,
                })
            })
            .await?;

        self.merge_prepare_steps();
        let Some(prepared) = prepared else {
            return Ok(());
        };

        // 6. Forward steps + guaranteed cleanup
        let forward_res = self.go_forward(&prepared).await;
        let cleanup_res = self.clean_up().await;
        forward_res?;
        cleanup_res
    }

    fn merge_prepare_steps(&mut self) {
        let positions: Vec<usize> = self
            .steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.step == "prepare")
            .map(|(i, _)| i)
            .collect();
        if positions.len() != 2 {
            return;
        }
        let second = self.steps.remove(positions[1]);
        let first = &mut self.steps[positions[0]];
        first.duration_in_ms = first.duration_in_ms.saturating_add(second.duration_in_ms);
        first.status = second.status;
        if second.fault.is_some() {
            first.fault = second.fault;
        }
    }

    async fn go_forward(&mut self, prepared: &PreparedRun) -> Result<(), LifecycleErr> {
        let cloud = self.cloud;

        if self.options.is_floating_ip_enabled && prepared.floating_network_id.is_some() {
            let sg_name = self.name_of("sg")?;
            let run_id = self.run_id.clone();
            let made_sg = Arc::new(Mutex::new(None::<OpenStackOwnedResource>));
            let made_ref = Arc::clone(&made_sg);
            let _ = self
                .run_step("security_group_create", true, || async move {
                    let sg = cloud.create_security_group(sg_name, run_id).await?;
                    *made_ref.lock() = Some(sg.clone());
                    cloud.allow_ping(&sg).await?;
                    Ok(())
                })
                .await?;
            self.security_group = made_sg.lock().take();
        }

        let srv_name = self.name_of("server")?;
        let run_id = self.run_id.clone();
        let sg_for_boot = self.security_group.clone();
        let fid = prepared.flavor_id.clone();
        let iid = prepared.image_id.clone();
        let nid = prepared.network_id.clone();
        let created_srv = self
            .run_step("server_create", true, || async move {
                cloud
                    .create_server(srv_name, run_id, &fid, &iid, &nid, sg_for_boot.as_ref())
                    .await
            })
            .await?;

        self.trace_id = self
            .steps
            .iter()
            .find(|s| s.step == "server_create")
            .and_then(|s| s.trace_id.clone());

        let Some(server) = created_srv else {
            return Ok(());
        };
        self.server = Some(server.clone());

        let active_timeout = self.forward_time(SERVER_ACTIVE_TIMEOUT_IN_MS);
        let srv_id = server.id.clone();
        let clock = Arc::clone(&self.deps.clock);
        let auth_url = self.job.auth_url.clone();
        let active_ok = self
            .run_step("server_active", false, || {
                let srv_id = srv_id.clone();
                let clock = Arc::clone(&clock);
                let auth_url = auth_url.clone();
                async move {
                    wait_for_condition(
                        clock.as_ref(),
                        &auth_url,
                        active_timeout,
                        "nova",
                        "The server never reached ACTIVE",
                        || {
                            let srv_id = srv_id.clone();
                            async move {
                                let row = cloud.get_server(&srv_id).await.map_err(Err)?;
                                let Some(row) = row else {
                                    return Err(Ok(fault_err(
                                        "nova",
                                        "The server is gone: Nova no longer has it.",
                                        Some(404),
                                    )));
                                };
                                let st = str_val(row.get("status"));
                                if st == "ACTIVE" {
                                    return Ok(WaitPoll::Done);
                                }
                                if st == "ERROR" {
                                    return Err(Ok(LifecycleErr::Fault(read_server_fault(&row))));
                                }
                                let task = str_val(row.get("OS-EXT-STS:task_state"));
                                let task_part = if task.is_empty() {
                                    String::new()
                                } else {
                                    format!(" ({task})")
                                };
                                Ok(WaitPoll::Pending(Some(format!(
                                    "Nova still says {st}{task_part}, and gave no fault."
                                ))))
                            }
                        },
                    )
                    .await
                }
            })
            .await?
            .is_some();

        if !active_ok {
            return Ok(());
        }

        if self.options.is_floating_ip_enabled {
            self.floating_ip_part(&server, prepared).await?;
        }

        if self.options.is_volume_enabled && self.cloud.has_volume_service() {
            self.volume_part(&server).await?;
        }

        Ok(())
    }

    async fn floating_ip_part(
        &mut self,
        server: &OpenStackOwnedResource,
        prepared: &PreparedRun,
    ) -> Result<(), LifecycleErr> {
        if let Some(ref fip_err) = prepared.floating_network_error {
            let err = fip_err.clone();
            let _ = self
                .run_step("floating_ip_create", false, || async move {
                    Err::<(), LifecycleErr>(LifecycleErr::Fault(err))
                })
                .await?;
            return Ok(());
        }

        if self
            .steps
            .iter()
            .any(|s| s.step == "security_group_create" && s.status == "Failed")
        {
            return Ok(());
        }

        let fip_name = self.name_of("fip")?;
        let run_id = self.run_id.clone();
        let net_id = prepared.floating_network_id.clone().unwrap_or_default();
        let srv_id = server.id.clone();
        let cloud = self.cloud;
        let made = self
            .run_step("floating_ip_create", true, || async move {
                let port = cloud.get_port_of_server(&srv_id).await?;
                let port_id = port
                    .as_ref()
                    .and_then(|p| p.get("id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        fault_err(
                            "neutron",
                            "The server is ACTIVE, and Neutron says it has no port.",
                            None,
                        )
                    })?
                    .to_string();
                cloud
                    .create_floating_ip(fip_name, run_id, &net_id, &port_id)
                    .await
            })
            .await?;

        let Some((fip_res, addr)) = made else {
            return Ok(());
        };
        let fip_id = fip_res.id.clone();
        self.floating_ip = Some(fip_res);

        let wait_ms = self.forward_time(PING_TIMEOUT_IN_MS);
        let deps = self.deps;
        let _ = self
            .run_step("ping", false, || async move {
                if addr.parse::<IpAddr>().is_err() || is_forbidden_host_literal(&addr) {
                    return Err(fault_err(
                        "neutron",
                        format!(
                            "Neutron gave this floating IP the address {addr}, which a probe does not ping."
                        ),
                        None,
                    ));
                }
                let stop_at = deps.clock.now_ms() + wait_ms;
                loop {
                    if (deps.ping)(addr.clone(), PING_ATTEMPT_TIMEOUT_IN_MS).await {
                        return Ok(());
                    }
                    if deps.clock.now_ms() + PING_RETRY_DELAY_IN_MS as i64 >= stop_at {
                        break;
                    }
                    deps.clock.sleep(PING_RETRY_DELAY_IN_MS).await;
                }
                let fip_desc = match cloud.get_floating_ip(&fip_id).await {
                    Ok(Some(row)) => {
                        let st = str_val(row.get("status"));
                        format!(
                            "Neutron says its status is {}.",
                            if st.is_empty() { "unknown" } else { st }
                        )
                    }
                    Ok(None) => "Neutron says its status is unknown.".to_string(),
                    Err(_) => String::new(),
                };
                Err(fault_err(
                    "probe",
                    format!(
                        "No reply from {addr} in {}. {fip_desc}",
                        describe_wait(wait_ms)
                    ),
                    None,
                ))
            })
            .await?;
        Ok(())
    }

    async fn volume_part(&mut self, server: &OpenStackOwnedResource) -> Result<(), LifecycleErr> {
        let vol_name = self.name_of("volume")?;
        let run_id = self.run_id.clone();
        let size = self
            .options
            .volume_size_in_gib
            .unwrap_or(DEFAULT_OPENSTACK_LIFECYCLE_VOLUME_SIZE_IN_GIB);
        let vol_type = self.options.volume_type.clone();
        let avail_timeout = self.forward_time(VOLUME_AVAILABLE_TIMEOUT_IN_MS);
        let cloud = self.cloud;

        let created_vol = Arc::new(Mutex::new(None::<OpenStackOwnedResource>));
        let created_ref = Arc::clone(&created_vol);
        let clock = Arc::clone(&self.deps.clock);
        let auth_url = self.job.auth_url.clone();
        let vol_ok = self
            .run_step("volume_create", true, || async move {
                let vol = cloud
                    .create_volume(vol_name, run_id, size, vol_type.as_deref())
                    .await?;
                *created_ref.lock() = Some(vol.clone());
                let vol_id = vol.id.clone();
                wait_for_condition(
                    clock.as_ref(),
                    &auth_url,
                    avail_timeout,
                    "cinder",
                    "The volume never became available",
                    || {
                        let vol_id = vol_id.clone();
                        async move {
                            let row = cloud.get_volume(&vol_id).await.map_err(Err)?;
                            let Some(row) = row else {
                                return Err(Ok(fault_err(
                                    "cinder",
                                    "The volume is gone: Cinder no longer has it.",
                                    Some(404),
                                )));
                            };
                            let st = str_val(row.get("status"));
                            if st == "available" {
                                return Ok(WaitPoll::Done);
                            }
                            if st.starts_with("error") {
                                let msg = cloud
                                    .get_volume_messages(&vol_id)
                                    .await
                                    .ok()
                                    .and_then(|m| m.into_iter().next())
                                    .unwrap_or_else(|| {
                                        format!(
                                            "Cinder says the volume is in {st}, and gave no reason."
                                        )
                                    });
                                return Err(Ok(fault_err("cinder", msg, None)));
                            }
                            Ok(WaitPoll::Pending(Some(format!("Cinder still says {st}."))))
                        }
                    },
                )
                .await?;
                Ok(())
            })
            .await?
            .is_some();

        self.volume = created_vol.lock().take();
        if !vol_ok {
            return Ok(());
        }
        let Some(vol) = self.volume.clone() else {
            return Ok(());
        };

        let attach_timeout = self.forward_time(VOLUME_ATTACH_TIMEOUT_IN_MS);
        let attached_flag = Arc::new(Mutex::new(false));
        let flag_ref = Arc::clone(&attached_flag);
        let srv = server.clone();
        let clock = Arc::clone(&self.deps.clock);
        let auth_url = self.job.auth_url.clone();
        let _ = self
            .run_step("volume_attach", true, || async move {
                cloud.attach_volume(&srv, &vol).await?;
                *flag_ref.lock() = true;
                wait_for_condition(
                    clock.as_ref(),
                    &auth_url,
                    attach_timeout,
                    "cinder",
                    "The volume never attached",
                    || {
                        let vol_id = vol.id.clone();
                        let srv_id = srv.id.clone();
                        let flag_ref = Arc::clone(&flag_ref);
                        async move {
                            let row = cloud.get_volume(&vol_id).await.map_err(Err)?;
                            let Some(row) = row else {
                                return Err(Ok(fault_err(
                                    "cinder",
                                    "The volume is gone: Cinder no longer has it.",
                                    Some(404),
                                )));
                            };
                            let st = str_val(row.get("status"));
                            if st == "in-use" {
                                return Ok(WaitPoll::Done);
                            }
                            if st == "available" || st.starts_with("error") {
                                *flag_ref.lock() = false;
                                if let Some(cinder_msg) = cloud
                                    .get_volume_messages(&vol_id)
                                    .await
                                    .ok()
                                    .and_then(|m| m.into_iter().next())
                                {
                                    return Err(Ok(fault_err("cinder", cinder_msg, None)));
                                }
                                let nova_msg = cloud
                                    .get_attach_action_message(&srv_id)
                                    .await
                                    .ok()
                                    .flatten();
                                let msg = match nova_msg {
                                    Some(m) => format!(
                                        "Nova's attach_volume action says: {m}. Cinder says the volume is {st}."
                                    ),
                                    None => format!(
                                        "The attach was accepted, and Cinder says the volume is {st}. Neither service said why."
                                    ),
                                };
                                return Err(Ok(fault_err("nova", msg, None)));
                            }
                            Ok(WaitPoll::Pending(Some(format!("Cinder still says {st}."))))
                        }
                    },
                )
                .await
            })
            .await?;
        self.is_volume_attached = *attached_flag.lock();
        Ok(())
    }

    async fn clean_up(&mut self) -> Result<(), LifecycleErr> {
        let server = self.server.clone();
        let volume = self.volume.clone();
        let cloud = self.cloud;

        let mut vol_still_attached = false;
        if let (Some(ref srv), Some(ref vol)) = (&server, &volume) {
            if self.is_volume_attached {
                let detach_timeout = self.cleanup_time(VOLUME_DETACH_TIMEOUT_IN_MS);
                let srv = srv.clone();
                let vol = vol.clone();
                let clock = Arc::clone(&self.deps.clock);
                let auth_url = self.job.auth_url.clone();
                let detached = self
                    .run_step("volume_detach", true, || async move {
                        cloud.detach_volume(&srv, &vol).await?;
                        wait_for_condition(
                            clock.as_ref(),
                            &auth_url,
                            detach_timeout,
                            "cinder",
                            "The volume never detached",
                            || {
                                let vol_id = vol.id.clone();
                                async move {
                                    let row = cloud.get_volume(&vol_id).await.map_err(Err)?;
                                    match row {
                                        None => Ok(WaitPoll::Done),
                                        Some(r) if str_val(r.get("status")) == "available" => {
                                            Ok(WaitPoll::Done)
                                        }
                                        Some(r) => Ok(WaitPoll::Pending(Some(format!(
                                            "Cinder still says {}.",
                                            str_val(r.get("status"))
                                        )))),
                                    }
                                }
                            },
                        )
                        .await
                    })
                    .await?
                    .is_some();
                vol_still_attached = !detached;
            }
        }

        if let Some(ref vol) = volume {
            if !vol_still_attached {
                self.delete_volume_step(vol).await?;
            }
        }

        if let Some(fip) = self.floating_ip.clone() {
            let _ = self
                .run_step("floating_ip_delete", true, || async move {
                    cloud.delete_floating_ip(&fip).await
                })
                .await?;
        }

        if let Some(srv) = server.clone() {
            let del_timeout = self.cleanup_time(SERVER_DELETE_TIMEOUT_IN_MS);
            let clock = Arc::clone(&self.deps.clock);
            let auth_url = self.job.auth_url.clone();
            let _ = self
                .run_step("server_delete", true, || async move {
                    cloud.delete_server(&srv).await?;
                    wait_for_condition(
                        clock.as_ref(),
                        &auth_url,
                        del_timeout,
                        "nova",
                        "The server was not gone",
                        || {
                            let srv_id = srv.id.clone();
                            async move {
                                let row = cloud.get_server(&srv_id).await.map_err(Err)?;
                                match row {
                                    None => Ok(WaitPoll::Done),
                                    Some(r) if str_val(r.get("status")) == "DELETED" => {
                                        Ok(WaitPoll::Done)
                                    }
                                    Some(r) => {
                                        let st = str_val(r.get("status"));
                                        let task = str_val(r.get("OS-EXT-STS:task_state"));
                                        let tp = if task.is_empty() {
                                            String::new()
                                        } else {
                                            format!(" ({task})")
                                        };
                                        Ok(WaitPoll::Pending(Some(format!(
                                            "Nova still says {st}{tp}."
                                        ))))
                                    }
                                }
                            }
                        },
                    )
                    .await
                })
                .await?;
        }

        if let Some(ref vol) = volume {
            if vol_still_attached {
                self.delete_volume_step(vol).await?;
            }
        }

        if let Some(sg) = self.security_group.clone() {
            let sg_timeout = self.cleanup_time(SECURITY_GROUP_DELETE_TIMEOUT_IN_MS);
            let clock = Arc::clone(&self.deps.clock);
            let auth_url = self.job.auth_url.clone();
            let _ = self
                .run_step("security_group_delete", true, || async move {
                    wait_for_condition(
                        clock.as_ref(),
                        &auth_url,
                        sg_timeout,
                        "neutron",
                        "The security group was not gone",
                        || {
                            let sg = sg.clone();
                            async move {
                                match cloud.delete_security_group(&sg).await {
                                    Ok(()) => Ok(WaitPoll::Done),
                                    Err(LifecycleErr::Fault(ref f)) if f.code == Some(409) => {
                                        Ok(WaitPoll::Pending(Some(f.message.clone())))
                                    }
                                    Err(err) => Err(Ok(err)),
                                }
                            }
                        },
                    )
                    .await
                })
                .await?;
        }

        self.check_nothing_is_left().await
    }

    async fn delete_volume_step(
        &mut self,
        vol: &OpenStackOwnedResource,
    ) -> Result<(), LifecycleErr> {
        let vol = vol.clone();
        let timeout = self.cleanup_time(VOLUME_DELETE_TIMEOUT_IN_MS);
        let cloud = self.cloud;
        let clock = Arc::clone(&self.deps.clock);
        let auth_url = self.job.auth_url.clone();
        let _ = self
            .run_step("volume_delete", true, || async move {
                cloud.delete_volume(&vol).await?;
                wait_for_condition(
                    clock.as_ref(),
                    &auth_url,
                    timeout,
                    "cinder",
                    "The volume was not gone",
                    || {
                    let vol_id = vol.id.clone();
                    async move {
                        let row = cloud.get_volume(&vol_id).await.map_err(Err)?;
                        let Some(row) = row else {
                            return Ok(WaitPoll::Done);
                        };
                        let st = str_val(row.get("status"));
                        if st == "error_deleting" {
                            let msg = cloud
                                .get_volume_messages(&vol_id)
                                .await
                                .ok()
                                .and_then(|m| m.into_iter().next())
                                .unwrap_or_else(|| {
                                    "Cinder says the volume is in error_deleting, and gave no reason.".to_string()
                                });
                            return Err(Ok(fault_err("cinder", msg, None)));
                        }
                        Ok(WaitPoll::Pending(Some(format!("Cinder still says {st}."))))
                    }
                })
                .await
            })
            .await?;
        Ok(())
    }

    async fn check_nothing_is_left(&mut self) -> Result<(), LifecycleErr> {
        match list_owned_resources(
            self.cloud,
            &self.job.check_key,
            &self.project_id,
            self.deps.clock.as_ref(),
        )
        .await
        {
            Ok(listing) => {
                let mine: Vec<OpenStackOwnedResource> = listing
                    .owned
                    .iter()
                    .filter(|r| r.run_id == self.run_id)
                    .cloned()
                    .collect();
                if mine.is_empty() {
                    return Ok(());
                }
                let res = remove_owned_resources(
                    self.cloud,
                    self.deps.clock.as_ref(),
                    &mine,
                    &listing.owned,
                )
                .await;
                self.leftover_count = mine.len().saturating_sub(res.removed.len());
                if !res.removed.is_empty() {
                    let names: Vec<&str> = res.removed.iter().map(|r| r.name.as_str()).collect();
                    self.warnings.push(format!(
                        "Deleted {} of this run's own that its steps had not: {}.",
                        res.removed.len(),
                        names.join(", ")
                    ));
                }
                self.warnings.extend(res.errors);
                Ok(())
            }
            Err(LifecycleErr::Refused(msg)) => Err(LifecycleErr::Refused(msg)),
            Err(LifecycleErr::Fault(f)) => {
                self.warnings.push(format!(
                    "Could not check that this run left nothing behind: {}",
                    f.message
                ));
                Ok(())
            }
        }
    }

    fn phases(&self) -> BTreeMap<String, String> {
        let ran = |phase: &str| {
            self.steps
                .iter()
                .filter(|s| step_phase(&s.step) == phase)
                .collect::<Vec<_>>()
        };
        let failed = |phase: &str| ran(phase).iter().any(|s| s.status == "Failed");
        let passed_step = |step: &str| {
            self.steps
                .iter()
                .any(|s| s.step == step && s.status == "Passed")
        };
        let verdict = |phase: &str, last_step: &str| -> String {
            if failed(phase) {
                "Failed".to_string()
            } else if passed_step(last_step) {
                "Passed".to_string()
            } else {
                "NotReached".to_string()
            }
        };

        let mut map = BTreeMap::new();
        map.insert(
            "credential".to_string(),
            verdict("credential", "credential_check"),
        );
        map.insert("boot".to_string(), verdict("boot", "server_active"));
        map.insert(
            "floating_ip".to_string(),
            if self.options.is_floating_ip_enabled {
                verdict("floating_ip", "ping")
            } else {
                "Off".to_string()
            },
        );
        map.insert(
            "volume".to_string(),
            if self.options.is_volume_enabled && self.cloud.has_volume_service() {
                verdict("volume", "volume_attach")
            } else {
                "Off".to_string()
            },
        );
        map.insert(
            "cleanup".to_string(),
            if failed("cleanup") {
                "Failed".to_string()
            } else if !ran("cleanup").is_empty() {
                "Passed".to_string()
            } else {
                "NotReached".to_string()
            },
        );
        map
    }

    fn finish(mut self) -> OpenStackLifecycleRun {
        let first_failure = self.steps.iter().find(|s| s.status == "Failed").cloned();
        if first_failure.is_some() && self.status == "Succeeded" {
            self.status = "Failed".to_string();
        }
        if self.options.is_volume_enabled && !self.cloud.has_volume_service() {
            self.warnings.push(format!(
                "The check is set to attach a volume, and region {} has no Cinder in its catalog, so it left that out.",
                self.region_name
            ));
        }

        let phases = self.phases();
        let finished_at = iso_ms(self.now());
        OpenStackLifecycleRun {
            run_id: self.run_id,
            region_name: self.region_name,
            started_at: iso_ms(self.started_at),
            finished_at,
            status: self.status,
            failed_step: first_failure.as_ref().map(|f| f.step.clone()),
            fault: first_failure.and_then(|f| f.fault),
            message: self.message,
            steps: self.steps,
            phases,
            janitor: self.janitor,
            leftover_count: self.leftover_count,
            verified_project_id: Some(self.project_id),
            verified_project_name: self.project_name,
            trace_id: self.trace_id,
            request_count: self.cloud.request_count(),
            write_count: self.cloud.write_count(),
            warnings: self.warnings,
        }
    }
}

pub(super) fn unstarted_run(
    region_name: String,
    run_id: String,
    started_at: i64,
    finished_at: i64,
    status: &str,
    token_step: OpenStackLifecycleStepResult,
    message: Option<String>,
) -> OpenStackLifecycleRun {
    let is_failed = token_step.status == "Failed";
    let mut phases = BTreeMap::new();
    phases.insert(
        "credential".to_string(),
        if is_failed { "Failed" } else { "Passed" }.to_string(),
    );
    OpenStackLifecycleRun {
        run_id,
        region_name,
        started_at: iso_ms(started_at),
        finished_at: iso_ms(finished_at),
        status: status.to_string(),
        failed_step: is_failed.then(|| "token".to_string()),
        fault: if is_failed {
            token_step.fault.clone()
        } else {
            None
        },
        message,
        steps: vec![token_step],
        phases,
        janitor: None,
        leftover_count: 0,
        verified_project_id: None,
        verified_project_name: None,
        trace_id: None,
        request_count: 1,
        write_count: 0,
        warnings: Vec::new(),
    }
}

pub(super) fn lifecycle_endpoints(
    catalog: &[OpenStackCatalogService],
    region_name: &str,
    identity_url: &str,
    endpoint_interface: &str,
) -> Option<LifecycleEndpoints> {
    let url_of = |svc: OpenStackServiceType| {
        find_openstack_endpoint(catalog, svc, region_name, endpoint_interface)
            .map(|u| to_openstack_service_base_url(svc, &u))
    };
    let compute = url_of(OpenStackServiceType::Compute)?;
    let network = url_of(OpenStackServiceType::Network)?;
    Some(LifecycleEndpoints {
        identity: identity_url.to_string(),
        compute,
        network,
        volume: url_of(OpenStackServiceType::Volume),
        image: url_of(OpenStackServiceType::Image),
    })
}

/// Runs one lifecycle check across all configured regions (`OpenStackLifecycleCheck.run`).
pub async fn run_openstack_lifecycle_check(
    job: &OpenStackLifecycleCheckJob,
    deps: &OpenStackCheckDeps,
) -> Vec<OpenStackLifecycleRun> {
    let started_at = deps.clock.now_ms();

    let make_unstarted = |regions: &[String],
                          status: &str,
                          token_step: OpenStackLifecycleStepResult,
                          message: Option<String>| {
        let targets: Vec<String> = if regions.is_empty() {
            vec![String::new()]
        } else {
            regions.to_vec()
        };
        targets
            .into_iter()
            .map(|rn| {
                unstarted_run(
                    rn,
                    build_openstack_check_run_id(started_at, &(deps.random_hex)(3)),
                    started_at,
                    deps.clock.now_ms(),
                    status,
                    token_step.clone(),
                    message.clone(),
                )
            })
            .collect::<Vec<_>>()
    };

    let failed_login = |source: &str, message: String| {
        make_unstarted(
            &job.regions,
            "Failed",
            OpenStackLifecycleStepResult {
                step: "token".to_string(),
                status: "Failed".to_string(),
                duration_in_ms: (deps.clock.now_ms() - started_at).max(0) as u64,
                fault: Some(OpenStackCheckFault {
                    source: source.to_string(),
                    code: None,
                    message: bound_fault_message(&message),
                }),
                trace_id: None,
            },
            None,
        )
    };

    let address = match normalize_openstack_auth_url(&job.auth_url) {
        Ok(addr) => addr,
        Err(err) => return failed_login("probe", err),
    };

    let backoff_key = get_openstack_credential_key(
        &job.open_stack_cloud_check_id,
        &address.url,
        &job.credential,
        &job.trusted_certificate_fingerprints,
    );

    if let Some(held) = deps.backoff.check(&backoff_key, started_at) {
        return failed_login(
            "keystone",
            format!(
                "{} Repeating a refused credential is what locks an account, so the probe asks again at {}.",
                held.message,
                iso_ms(held.next_try_at)
            ),
        );
    }

    let transport = (deps.create_transport)(
        job.trusted_certificate_fingerprints.clone(),
        Arc::clone(&deps.resolve),
        None,
    );

    let token = match keystone_login(
        &address.url,
        &job.credential,
        transport.as_ref(),
        &deps.user_agent,
        Some(LIFECYCLE_KEYSTONE_TIMEOUT_IN_MS),
    )
    .await
    {
        Ok(t) => t,
        Err(err) => {
            let classified = classify_openstack_error(&err, &address.host, address.port);
            if matches!(
                classified.code,
                OpenStackCollectionErrorCode::InvalidCredential
                    | OpenStackCollectionErrorCode::WrongProjectScope
            ) {
                deps.backoff.record_failure(OpenStackBackoffFailure {
                    key: &backoff_key,
                    now_ms: deps.clock.now_ms(),
                    random: deps.clock.random(),
                    base_in_ms: REFUSED_CREDENTIAL_BACKOFF_BASE_IN_MS,
                    max_in_ms: MAX_REFUSED_CREDENTIAL_BACKOFF_IN_MS,
                    code: classified.code,
                    message: classified.message.clone(),
                    presented_certificate: None,
                });
            }
            return failed_login("keystone", classified.message);
        }
    };

    deps.backoff.record_success(&backoff_key);

    let token_step = OpenStackLifecycleStepResult {
        step: "token".to_string(),
        status: "Passed".to_string(),
        duration_in_ms: (deps.clock.now_ms() - started_at).max(0) as u64,
        fault: None,
        trace_id: None,
    };

    let expected_project = job.expected_project_name.clone();
    let pinned_project = job
        .pinned_project_id
        .clone()
        .or_else(|| token.project_id.clone());
    let get_refusal: RefusalFn = Arc::new(move |candidate: &OpenStackToken| {
        get_openstack_check_token_refusal(candidate, &expected_project, pinned_project.as_deref())
    });

    if let Some(refusal) = (get_refusal)(&token) {
        return make_unstarted(&job.regions, "Refused", token_step, Some(refusal));
    }

    let in_catalog = get_openstack_catalog_regions(&token.catalog);
    let regions: Vec<String> = if !job.regions.is_empty() {
        job.regions.clone()
    } else {
        in_catalog.clone()
    };

    if regions.is_empty() {
        return failed_login(
            "keystone",
            "Keystone gave this credential a token with no endpoints in it, so the probe cannot tell where any service answers.".to_string(),
        );
    }

    let auth_url_owned = address.url.clone();
    let cred_owned = job.credential.clone();
    let ua_owned = deps.user_agent.clone();
    let transport_for_login = Arc::clone(&transport);
    let refusal_for_login = Arc::clone(&get_refusal);
    let login_fn: KeystoneLoginFn = Arc::new(move || {
        let auth_url = auth_url_owned.clone();
        let cred = cred_owned.clone();
        let ua = ua_owned.clone();
        let tr = Arc::clone(&transport_for_login);
        let refusal = Arc::clone(&refusal_for_login);
        Box::pin(async move {
            let fresh = keystone_login(
                &auth_url,
                &cred,
                tr.as_ref(),
                &ua,
                Some(LIFECYCLE_KEYSTONE_TIMEOUT_IN_MS),
            )
            .await?;
            if let Some(msg) = (refusal)(&fresh) {
                return Err(OpenStackTransportError::Collection {
                    code: OpenStackCollectionErrorCode::NoPermission,
                    message: msg,
                });
            }
            Ok(fresh)
        })
    });

    let session = Arc::new(OpenStackKeystoneSession::new(
        token.clone(),
        false,
        HashSet::new(),
        login_fn,
    ));

    let budget_in_ms = lifecycle_budget_ms(job.interval_in_minutes);
    let runs: Arc<Mutex<Vec<OpenStackLifecycleRun>>> = Arc::new(Mutex::new(Vec::new()));
    let identity_url = format!("{}/v3", address.url.trim_end_matches('/'));

    map_with_limit(regions, LIFECYCLE_REGIONS_AT_A_TIME, |region_name| {
        let runs = Arc::clone(&runs);
        let transport = Arc::clone(&transport);
        let session = Arc::clone(&session);
        let get_refusal = Arc::clone(&get_refusal);
        let token = token.clone();
        let token_step = token_step.clone();
        let in_catalog = in_catalog.clone();
        let identity_url = identity_url.clone();
        async move {
            let Some(endpoints) = lifecycle_endpoints(
                &token.catalog,
                &region_name,
                &identity_url,
                &job.endpoint_interface,
            ) else {
                let mut r = unstarted_run(
                    region_name.clone(),
                    build_openstack_check_run_id(started_at, &(deps.random_hex)(3)),
                    started_at,
                    deps.clock.now_ms(),
                    "Failed",
                    token_step,
                    None,
                );
                r.failed_step = Some("prepare".to_string());
                r.fault = Some(OpenStackCheckFault {
                    source: "keystone".to_string(),
                    code: None,
                    message: bound_fault_message(&format!(
                        "The catalog has no compute or network endpoint in region {region_name}, on the {} interface. It names {}.",
                        job.endpoint_interface,
                        in_catalog.join(", ")
                    )),
                });
                r.phases.insert("boot".to_string(), "Failed".to_string());
                runs.lock().push(r);
                return;
            };

            let cloud = OpenStackLifecycleCloud {
                region_name: region_name.clone(),
                transport,
                clock: Arc::clone(&deps.clock),
                session,
                endpoints,
                user_agent: deps.user_agent.clone(),
                get_refusal,
                os_profiler_key: job.os_profiler_key.clone(),
                random_uuid: Arc::clone(&deps.random_uuid),
                hard_stop_at: started_at + budget_in_ms + CLEANUP_RESERVE_IN_MS,
                clients: Mutex::new(HashMap::new()),
                writes: Mutex::new(Vec::new()),
                trace_base_id: Mutex::new(None),
            };

            let run_id = build_openstack_check_run_id(started_at, &(deps.random_hex)(3));
            let region_run = RegionRun {
                job,
                deps,
                cloud: &cloud,
                region_name,
                run_id,
                started_at,
                project_id: token.project_id.clone().unwrap_or_default(),
                project_name: token.project_name.clone(),
                options: job.options.clone(),
                budget_in_ms,
                steps: Vec::new(),
                warnings: Vec::new(),
                status: "Succeeded".to_string(),
                message: None,
                janitor: None,
                leftover_count: 0,
                trace_id: None,
                security_group: None,
                server: None,
                floating_ip: None,
                volume: None,
                is_volume_attached: false,
            };
            let outcome = region_run.execute(token_step).await;
            runs.lock().push(outcome);
        }
    })
    .await;

    let out = runs.lock().clone();
    out
}

#[cfg(test)]
mod helper_tests {
    use super::*;

    #[test]
    fn lifecycle_run_helpers_cover_phases_sources_faults_names_and_selectors() {
        assert_eq!(step_phase("token"), "credential");
        assert_eq!(step_phase("credential_check"), "credential");
        assert_eq!(step_phase("prepare"), "boot");
        assert_eq!(step_phase("server_create"), "boot");
        assert_eq!(step_phase("server_active"), "boot");
        assert_eq!(step_phase("security_group_create"), "floating_ip");
        assert_eq!(step_phase("floating_ip_create"), "floating_ip");
        assert_eq!(step_phase("ping"), "floating_ip");
        assert_eq!(step_phase("volume_create"), "volume");
        assert_eq!(step_phase("volume_attach"), "volume");
        assert_eq!(step_phase("server_delete"), "cleanup");

        assert_eq!(step_source("server_create"), "nova");
        assert_eq!(step_source("volume_create"), "cinder");
        assert_eq!(step_source("token"), "keystone");
        assert_eq!(step_source("ping"), "probe");
        assert_eq!(step_source("floating_ip_create"), "neutron");

        let f_with =
            read_server_fault(&json!({"fault": {"code": 500, "message": "No valid host"}}));
        assert_eq!(f_with.code, Some(500));
        assert!(f_with.message.contains("No valid host"));
        let f_empty = read_server_fault(&json!({}));
        assert_eq!(f_empty.code, None);
        assert!(f_empty.message.contains("ERROR"));

        let r1 = json!({"id": "id-1", "name": "alpha"});
        let r2 = json!({"id": "id-2", "name": ""});
        let r3 = json!({"id": "id-3", "name": "alpha"});
        assert_eq!(names_of(&[&r1, &r2]), "alpha, id-2");

        let rows = vec![r1, r2, r3];
        assert_eq!(
            find_by_id_or_name(&rows, "id-2", "net")
                .ok()
                .and_then(|v| v.get("id"))
                .and_then(Value::as_str),
            Some("id-2")
        );
        assert!(find_by_id_or_name(&rows, "missing", "net").is_err());
        assert!(find_by_id_or_name(&rows, "alpha", "net").is_err());
        let uniq = vec![json!({"id": "id-9", "name": "only"})];
        assert_eq!(
            find_by_id_or_name(&uniq, "only", "net")
                .ok()
                .and_then(|v| v.get("id"))
                .and_then(Value::as_str),
            Some("id-9")
        );

        assert!(choose_image(&[]).is_none());
        let imgs = vec![
            json!({"id": "big", "name": "ubuntu-24", "size": 5000}),
            json!({"id": "small", "name": "cirros-0.6", "size": 100}),
        ];
        assert_eq!(
            choose_image(&imgs)
                .and_then(|v| v.get("id"))
                .and_then(Value::as_str),
            Some("small")
        );
    }
}
