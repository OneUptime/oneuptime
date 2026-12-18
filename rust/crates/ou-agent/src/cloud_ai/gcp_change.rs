//! Each catalog change on each kind of Google Cloud resource, as the ONE API call it maps to
//! (Compute Engine v1, Cloud Run Admin v2, Cloud SQL Admin v1, App Engine Admin v1), after the
//! reads that decide whether it may run and what it replaces (Node's `GcpCloud.change` and
//! `GcpChange` in `Executors/Cloud/GcpOperations.ts`).
//!
//! A change starts a long-running operation: it is polled briefly within the command's budget
//! and reported by name and status. Poll URLs are built by the agent from the operation's name on
//! the API's own host, never taken from the answer.
//!
//! Who it signs as: with `ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT` set, a change - its reads and its
//! call - runs as that write account, with a token the agent asks for that one change; the
//! agent's own service account only reads, and a dry run reads with it.

use super::gcp::{
    generate_gcp_write_token, own_token, project_id, project_number, service_account_email,
};
use super::http::{
    parse_json_object, read_array, read_integer, read_object, read_string, shorten_cloud_text,
    CloudHttpMethod, CloudTransportError,
};
use super::run::{
    arrow, bounds_of, CloudApiError, CloudChangeOutcome, CloudCommandRun, CloudError, CloudSend,
    DEFAULT_CLOUD_POLL_INTERVAL_MS, MAX_CLOUD_POLLS,
};
use super::settings::{
    get_service_account_project, RESOURCE_AI_CLOUD_OPERATIONS_ENV,
    RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV,
};
use ou_resource_policy::cloud_catalog::{with_cloud_article, CloudParamValue};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const COMPUTE_API: &str = "https://compute.googleapis.com/compute/v1";
pub const RUN_API: &str = "https://run.googleapis.com/v2";
pub const SQLADMIN_API: &str = "https://sqladmin.googleapis.com/v1";
pub const APPENGINE_API: &str = "https://appengine.googleapis.com/v1";

/// The most pages of a list read (`MAX_GCP_LIST_PAGES`).
pub const MAX_GCP_LIST_PAGES: usize = 10;

/// `OPERATION_NAME_PATTERN`: `^[A-Za-z0-9_-]{1,128}$`.
fn is_operation_name(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_lower_word(text: &str, most: usize) -> bool {
    (1..=most).contains(&text.len())
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// `RUN_OPERATION_PATTERN`: `projects/<p>/locations/<l>/operations/<id>`.
fn is_run_operation(text: &str) -> bool {
    match text.split('/').collect::<Vec<_>>().as_slice() {
        ["projects", project, "locations", location, "operations", id] => {
            is_lower_word(project, 63) && is_lower_word(location, 63) && is_operation_name(id)
        }
        _ => false,
    }
}

/// `APPENGINE_OPERATION_PATTERN`: `apps/<project>/operations/<id>`.
fn is_app_engine_operation(text: &str) -> bool {
    match text.split('/').collect::<Vec<_>>().as_slice() {
        ["apps", project, "operations", id] => is_lower_word(project, 63) && is_operation_name(id),
        _ => false,
    }
}

fn is_project_number(text: &str) -> bool {
    (1..=20).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// A map member's string values (`readLabels`).
fn read_labels(object: Option<&Map<String, Value>>, key: &str) -> BTreeMap<String, String> {
    read_object(object, key)
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            value
                .as_str()
                .map(|value| (name.clone(), value.to_string()))
        })
        .collect()
}

/// `projects/p/locations/l/services/s/revisions/s-00042-abc` -> `s-00042-abc`
/// (`shortRevisionName`).
pub fn short_revision_name(name: &str) -> String {
    name.rsplit_once('/')
        .map_or(name, |(_, short)| short)
        .to_string()
}

fn created_ms(entry: &Map<String, Value>, key: &str) -> i64 {
    read_string(Some(entry), key)
        .and_then(|created| chrono::DateTime::parse_from_rfc3339(created).ok())
        .map_or(0, |created| created.timestamp_millis())
}

/// A resource named by a project number the agent could not place before it ran
/// (`verifyGcpProject`): the metadata server says which project it runs in, by id and number.
pub async fn verify_gcp_project(run: &CloudCommandRun, account_id: &str) -> Result<(), CloudError> {
    let Some(resource) = run.command.resource.as_ref() else {
        return Ok(());
    };
    let write_project = run
        .settings
        .gcp_write_service_account
        .as_deref()
        .map(get_service_account_project);
    let resource_named_otherwise = resource.account_id != account_id;
    let write_named_otherwise = write_project
        .as_deref()
        .is_some_and(|project| project != account_id);
    if !resource_named_otherwise && !write_named_otherwise {
        return Ok(());
    }
    let what = "which project it runs in (the metadata server)";
    let known_id = project_id(run)
        .await
        .map_err(|error| run.read_failed(what, error))?;
    let known_number = project_number(run)
        .await
        .map_err(|error| run.read_failed(what, error))?;
    let names = |name: &str| known_id == name || known_number == name;
    if resource_named_otherwise && !(names(account_id) && names(&resource.account_id)) {
        return run.refuse(format!(
            "{} is in Google Cloud project {}, and this agent acts in project {account_id} only",
            resource.id, resource.account_id
        ));
    }
    if let Some(write_project) = write_project.filter(|_| write_named_otherwise) {
        if !(known_id == write_project && known_number == account_id) {
            return run.refuse(format!(
                "{RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV} names a service account of project {write_project}, but the agent serves project {account_id}, so it changes nothing. Set it to a service account of project {account_id}"
            ));
        }
    }
    Ok(())
}

/// One Google Cloud change: its token, its reads, its call and the operation it starts
/// (`GcpChange`).
pub struct GcpChange<'a> {
    run: &'a mut CloudCommandRun,
    token: String,
    identity: String,
    who: String,
    project: String,
}

impl std::fmt::Debug for GcpChange<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GcpChange")
            .field("identity", &self.identity)
            .field("project", &self.project)
            .finish_non_exhaustive()
    }
}

impl<'a> GcpChange<'a> {
    /// The change's identity and token (`GcpCloud.change`).
    pub async fn new(
        run: &'a mut CloudCommandRun,
        served_project: &str,
    ) -> Result<GcpChange<'a>, CloudError> {
        let own = own_token(run).await.map_err(|error| {
            run.read_failed("to sign the agent in (the metadata server)", error)
        })?;
        // The account a refusal names; best effort (the token is what matters).
        let email = service_account_email(run).await.ok();
        let write_account = if run.dry_run {
            None
        } else {
            run.settings.gcp_write_service_account.clone()
        };
        let mut token = own.clone();
        let mut identity = email.as_deref().map_or_else(
            || "the agent's service account".to_string(),
            |email| format!("the service account {email}"),
        );
        let mut who = email.as_deref().map_or_else(
            || "The agent's service account".to_string(),
            |email| format!("The service account {email}"),
        );
        if let Some(account) = write_account {
            token = generate_gcp_write_token(run, &own, &account).await.map_err(|error| {
                run.read_failed(
                    &format!(
                        "to sign in as the write service account {account} for this change ({} minutes)",
                        super::gcp::GCP_WRITE_TOKEN_LIFETIME_SECONDS / 60
                    ),
                    error,
                )
            })?;
            identity =
                format!("the write service account {account}, with a token for this change alone");
            who = format!("The write service account {account}");
        }
        let resource_project = run.part("project");
        let project = if is_project_number(&resource_project) && !is_project_number(served_project)
        {
            served_project.to_string()
        } else {
            resource_project
        };
        Ok(GcpChange {
            run,
            token,
            identity,
            who,
            project,
        })
    }

    fn name(&self) -> String {
        self.run.part("name")
    }

    fn api_call(&self, detail: &str) -> String {
        format!(
            "API call: {}{}, as {}.",
            self.run.command.kind_spec.api_call,
            if detail.is_empty() {
                String::new()
            } else {
                format!(" ({detail})")
            },
            self.identity
        )
    }

    /// One call (`GcpClient.request`).
    async fn request(
        &self,
        method: CloudHttpMethod,
        url: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
        permission: &str,
    ) -> Result<Map<String, Value>, CloudError> {
        let mut parsed =
            url::Url::parse(url).map_err(|error| CloudError::Failed(error.to_string()))?;
        if !query.is_empty() {
            let kept: Vec<(String, String)> = parsed
                .query_pairs()
                .filter(|(name, _)| !query.iter().any(|(set, _)| set == name))
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect();
            let mut pairs = parsed.query_pairs_mut();
            pairs.clear();
            for (name, value) in &kept {
                pairs.append_pair(name, value);
            }
            for (name, value) in query {
                pairs.append_pair(name, value);
            }
        }
        let origin = parsed.origin().ascii_serialization();
        let mut headers = vec![
            (
                "Authorization".to_string(),
                format!("Bearer {}", self.token),
            ),
            ("Accept".to_string(), "application/json".to_string()),
            (
                "User-Agent".to_string(),
                self.run.runtime.user_agent.clone(),
            ),
        ];
        let body = match body {
            Some(body) => {
                headers.push(("Content-Type".to_string(), "application/json".to_string()));
                Some(body.to_string())
            }
            None => (method == CloudHttpMethod::Post).then(String::new),
        };
        let response = self
            .run
            .send(CloudSend {
                method,
                url: parsed.to_string(),
                headers,
                body,
            })
            .await
            .map_err(|error| {
                CloudError::Transport(CloudTransportError::new(
                    error.kind,
                    format!("{permission} at {origin}: {}", error.message),
                ))
            })?;
        let object = parse_json_object(&response);
        if (200..300).contains(&response.status) {
            return Ok(object.unwrap_or_default());
        }
        let error = read_object(object.as_ref(), "error");
        let status = read_string(error, "status").map(str::to_string);
        let message = shorten_cloud_text(read_string(error, "message").unwrap_or_default());
        let head = format!(
            "Google Cloud refused {permission} (HTTP {}{}){}",
            response.status,
            status
                .as_deref()
                .map_or_else(String::new, |status| format!(" {status}")),
            if message.is_empty() {
                String::new()
            } else {
                format!(": {message}")
            }
        );
        if (300..400).contains(&response.status) {
            return Err(CloudError::Api(CloudApiError {
                status: response.status,
                code: status,
                description: format!(
                    "Google Cloud answered {permission} with a redirect (HTTP {}), which the agent never follows.",
                    response.status
                ),
                is_access_denied: false,
            }));
        }
        if response.status == 401 {
            return Err(CloudError::Api(CloudApiError {
                status: response.status,
                code: status,
                description: format!(
                    "{head}. Google Cloud did not accept the token of {}.",
                    self.identity
                ),
                is_access_denied: false,
            }));
        }
        let is_access_denied =
            response.status == 403 || status.as_deref() == Some("PERMISSION_DENIED");
        let operation = self.run.command.operation.name;
        Err(CloudError::Api(CloudApiError {
            status: response.status,
            code: status,
            description: if is_access_denied {
                format!(
                    "{head}. {} lacks {permission} on {}: the setup command's custom role grants it when {operation} is in {RESOURCE_AI_CLOUD_OPERATIONS_ENV} (cloud {operation} on {} needs {}).",
                    self.who,
                    self.run.resource_id(),
                    with_cloud_article(self.run.kind_name()),
                    self.run.command.kind_spec.permissions.join(", ")
                )
            } else {
                format!("{head}.")
            },
            is_access_denied,
        }))
    }

    async fn read(
        &self,
        what: &str,
        url: &str,
        permission: &str,
        query: &[(&str, &str)],
    ) -> Result<Map<String, Value>, CloudError> {
        self.request(CloudHttpMethod::Get, url, query, None, permission)
            .await
            .map_err(|error| self.run.read_failed(what, error))
    }

    /// THE change call (`change`).
    async fn change(
        &mut self,
        replaced: &[(&str, String)],
        method: CloudHttpMethod,
        url: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
        permission: &str,
    ) -> Result<Map<String, Value>, CloudError> {
        self.run.begin_change(
            replaced
                .iter()
                .map(|(key, value)| ((*key).to_string(), value.clone()))
                .collect(),
        )?;
        self.request(method, url, query, body, permission)
            .await
            .map_err(|error| self.run.change_failed(error))
    }

    /// Follow the operation a change started (`follow`): done (and how), still running when the
    /// budget ends, or a failure - which fails the command, as a change that ran.
    async fn follow(
        &self,
        operation: Map<String, Value>,
        poll_url: Option<String>,
        permission: &str,
    ) -> Result<String, CloudError> {
        let name = read_string(Some(&operation), "name")
            .unwrap_or_default()
            .to_string();
        let mut current = operation;
        let mut poll = 0usize;
        loop {
            let done = read_string(Some(&current), "status") == Some("DONE")
                || current.get("done") == Some(&Value::Bool(true));
            if let Some(error) = read_object(Some(&current), "error") {
                let first = read_array(Some(error), "errors")
                    .first()
                    .and_then(Value::as_object);
                let message = read_string(Some(error), "message")
                    .filter(|message| !message.is_empty())
                    .or_else(|| read_string(first, "message"))
                    .unwrap_or_default();
                return Err(CloudError::Change {
                    message: format!(
                        "Google Cloud accepted the change, then its operation {name} failed{}.",
                        if message.is_empty() {
                            String::new()
                        } else {
                            format!(": {}", shorten_cloud_text(message))
                        }
                    ),
                    answered: true,
                    timed_out: false,
                });
            }
            if done {
                return Ok(format!(
                    "Google Cloud carried the change out (operation {}).",
                    if name.is_empty() { "done" } else { &name }
                ));
            }
            let Some(url) = poll_url.as_deref() else {
                break;
            };
            if poll >= MAX_CLOUD_POLLS {
                break;
            }
            poll += 1;
            if !self.run.pause(DEFAULT_CLOUD_POLL_INTERVAL_MS).await {
                break;
            }
            match self.request(CloudHttpMethod::Get, url, &[], None, permission).await {
                Ok(next) => current = next,
                Err(error) => {
                    return Ok(format!(
                        "Google Cloud accepted the change (operation {name}); the agent could not follow it ({error})."
                    ))
                }
            }
        }
        Ok(format!(
            "Google Cloud accepted the change and was still carrying it out when the agent stopped waiting (operation {}, {}).",
            if name.is_empty() { "unnamed" } else { &name },
            read_string(Some(&current), "status")
                .filter(|status| !status.is_empty())
                .unwrap_or("running")
        ))
    }

    /// The change this command is.
    pub async fn run(mut self) -> Result<CloudChangeOutcome, CloudError> {
        let operation = self.run.command.operation.name;
        let kind = self
            .run
            .command
            .resource
            .as_ref()
            .and_then(|resource| resource.kind)
            .unwrap_or_default();
        match format!("{operation}/{kind}").as_str() {
            "start-instance/compute-instance"
            | "stop-instance/compute-instance"
            | "reboot-instance/compute-instance" => self.change_compute_instance().await,
            "scale-out/managed-instance-group" | "scale-in/managed-instance-group" => {
                self.resize_instance_group().await
            }
            "scale-out/cloud-run-service" | "scale-in/cloud-run-service" => {
                self.scale_cloud_run().await
            }
            "set-concurrency/cloud-run-service" => self.set_cloud_run_max_instances().await,
            "roll-back-service/cloud-run-service" => self.roll_back_cloud_run().await,
            "reboot-instance/cloud-sql-instance" | "fail-over-database/cloud-sql-instance" => {
                self.change_cloud_sql().await
            }
            "roll-back-service/app-engine-service" => self.roll_back_app_engine().await,
            "scale-out/app-engine-service" | "scale-in/app-engine-service" => {
                self.scale_app_engine().await
            }
            _ => self.run.refuse(format!(
                "the Google Cloud AI agent has no implementation of cloud {operation} for {}",
                with_cloud_article(self.run.kind_name())
            )),
        }
    }

    // ---- Compute Engine -------------------------------------------------------------------------

    /// Where the resource is: its zone, else its region (`computeScope`).
    fn compute_scope(&self) -> (String, bool, String) {
        let zone = self.run.part("zone");
        if !zone.is_empty() {
            return (
                format!("projects/{}/zones/{zone}", self.project),
                true,
                zone,
            );
        }
        let region = self.run.part("region");
        (
            format!("projects/{}/regions/{region}", self.project),
            false,
            region,
        )
    }

    fn compute_operation_url(&self, operation: &Map<String, Value>) -> Option<String> {
        let name = read_string(Some(operation), "name").unwrap_or_default();
        is_operation_name(name)
            .then(|| format!("{COMPUTE_API}/{}/operations/{name}", self.compute_scope().0))
    }

    async fn change_compute_instance(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let operation = self.run.command.operation.name;
        let (path, _, place) = self.compute_scope();
        let url = format!("{COMPUTE_API}/{path}/instances/{name}");
        let instance = self
            .read(
                &format!("about the VM {name} (compute.instances.get)"),
                &url,
                "compute.instances.get",
                &[],
            )
            .await?;
        self.run
            .check_required_tag(Some(&read_labels(Some(&instance), "labels")))?;
        let status = read_string(Some(&instance), "status")
            .unwrap_or_default()
            .to_string();
        let allowed: &[&str] = if operation == "start-instance" {
            &["TERMINATED", "STOPPED"]
        } else {
            &["RUNNING"]
        };
        if !allowed.contains(&status.as_str()) {
            return self.run.refuse(format!(
                "the VM {name} is {}, and cloud {operation} needs it {}, so nothing was changed",
                if status.is_empty() {
                    "in an unknown state"
                } else {
                    &status
                },
                if operation == "start-instance" {
                    "stopped (TERMINATED)"
                } else {
                    "RUNNING"
                }
            ));
        }
        let action = match operation {
            "start-instance" => "start",
            "stop-instance" => "stop",
            _ => "reset",
        };
        let replaced: Vec<(&str, String)> = if operation == "reboot-instance" {
            Vec::new()
        } else {
            vec![("state", status.to_lowercase())]
        };
        let answer = self
            .change(
                &replaced,
                CloudHttpMethod::Post,
                &format!("{url}/{action}"),
                &[],
                None,
                &format!("compute.instances.{action}"),
            )
            .await?;
        let poll = self.compute_operation_url(&answer);
        let followed = self
            .follow(answer, poll, "compute.zoneOperations.get")
            .await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                if operation == "reboot-instance" {
                    format!("VM {name} (zone {place}): reset \u{2014} a hard restart, like pressing its reset button.")
                } else {
                    format!(
                        "VM {name} (zone {place}): {}.",
                        arrow(
                            &status,
                            if operation == "start-instance" {
                                "RUNNING"
                            } else {
                                "TERMINATED"
                            }
                        )
                    )
                },
                self.api_call(&format!("POST {action}")),
                followed,
            ],
        })
    }

    async fn resize_instance_group(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let (path, zonal, place) = self.compute_scope();
        let url = format!("{COMPUTE_API}/{path}/instanceGroupManagers/{name}");
        let group = self
            .read(
                &format!(
                    "about the managed instance group {name} (compute.instanceGroupManagers.get)"
                ),
                &url,
                "compute.instanceGroupManagers.get",
                &[],
            )
            .await?;
        // A managed instance group carries no labels.
        self.run.check_required_tag(None)?;
        if read_string(read_object(Some(&group), "status"), "autoscaler")
            .is_some_and(|autoscaler| !autoscaler.is_empty())
        {
            return self.run.refuse(format!(
                "the managed instance group {name} is sized by its autoscaler, which would undo a resize: change the autoscaler's limits instead, so nothing was changed"
            ));
        }
        let Some(current) = read_integer(Some(&group), "targetSize") else {
            return self.run.refuse(format!(
                "Google Cloud described the managed instance group {name} without its target size, so nothing was changed"
            ));
        };
        let count =
            self.run
                .check_count(&bounds_of(current, "target size", None, None, None, None))?;
        let size = count.to_string();
        let answer = self
            .change(
                &[("count", current.to_string())],
                CloudHttpMethod::Post,
                &format!("{url}/resize"),
                &[("size", &size)],
                None,
                "compute.instanceGroupManagers.update",
            )
            .await?;
        let poll = self.compute_operation_url(&answer);
        let followed = self
            .follow(
                answer,
                poll,
                if zonal {
                    "compute.zoneOperations.get"
                } else {
                    "compute.regionOperations.get"
                },
            )
            .await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "Managed instance group {name} ({} {place}): target size {}.",
                    if zonal { "zone" } else { "region" },
                    arrow(current, count)
                ),
                self.api_call(&format!("size={count}")),
                followed,
            ],
        })
    }

    // ---- Cloud Run ------------------------------------------------------------------------------

    fn service_url(&self) -> String {
        format!(
            "{RUN_API}/projects/{}/locations/{}/services/{}",
            self.project,
            self.run.part("location"),
            self.name()
        )
    }

    async fn read_service(&self) -> Result<Map<String, Value>, CloudError> {
        let name = self.name();
        self.read(
            &format!("about the Cloud Run service {name} (run.services.get)"),
            &self.service_url(),
            "run.services.get",
            &[],
        )
        .await
    }

    fn run_operation_url(operation: &Map<String, Value>) -> Option<String> {
        let name = read_string(Some(operation), "name").unwrap_or_default();
        is_run_operation(name).then(|| format!("{RUN_API}/{name}"))
    }

    async fn patch_service(
        &mut self,
        replaced: &[(&str, String)],
        update_mask: &str,
        body: &Value,
    ) -> Result<Map<String, Value>, CloudError> {
        let url = self.service_url();
        self.change(
            replaced,
            CloudHttpMethod::Patch,
            &url,
            &[("updateMask", update_mask)],
            Some(body),
            "run.services.update",
        )
        .await
    }

    async fn scale_cloud_run(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let service = self.read_service().await?;
        self.run
            .check_required_tag(Some(&read_labels(Some(&service), "labels")))?;
        let scaling = read_object(Some(&service), "scaling");
        if read_string(scaling, "scalingMode") == Some("MANUAL") {
            return self.run.refuse(format!(
                "the Cloud Run service {name} uses manual scaling, which has no minimum instance count to change, so nothing was changed"
            ));
        }
        let current = read_integer(scaling, "minInstanceCount").unwrap_or(0);
        let template_maximum = read_integer(
            read_object(read_object(Some(&service), "template"), "scaling"),
            "maxInstanceCount",
        );
        let service_maximum = read_integer(scaling, "maxInstanceCount");
        let maximum = template_maximum
            .filter(|maximum| *maximum > 0)
            .or_else(|| service_maximum.filter(|maximum| *maximum > 0));
        let count = self.run.check_count(&bounds_of(
            current,
            "minimum instance count",
            None,
            None,
            maximum,
            Some("its maximum instances"),
        ))?;
        let answer = self
            .patch_service(
                &[("count", current.to_string())],
                "scaling.minInstanceCount",
                &json!({ "scaling": { "minInstanceCount": count } }),
            )
            .await?;
        let poll = Self::run_operation_url(&answer);
        let followed = self.follow(answer, poll, "run.operations.get").await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "Cloud Run service {name} ({}): minimum instances {}{}.",
                    self.run.part("location"),
                    arrow(current, count),
                    maximum.map_or_else(String::new, |maximum| format!(" (at most {maximum})"))
                ),
                self.api_call(&format!(
                    "updateMask=scaling.minInstanceCount, minInstanceCount={count}"
                )),
                followed,
            ],
        })
    }

    async fn set_cloud_run_max_instances(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let service = self.read_service().await?;
        self.run
            .check_required_tag(Some(&read_labels(Some(&service), "labels")))?;
        let current = read_integer(
            read_object(read_object(Some(&service), "template"), "scaling"),
            "maxInstanceCount",
        );
        let shown_current = match current {
            Some(current) if current > 0 => current.to_string(),
            _ => "none".to_string(),
        };
        let Some(value) = self
            .run
            .command
            .flags
            .get("value")
            .cloned()
            .filter(|value| value.to_string() != shown_current)
        else {
            return self.run.refuse(format!(
                "the Cloud Run service {name}'s maximum instances is already {shown_current}, so nothing was changed"
            ));
        };
        let is_none = value == CloudParamValue::Word("none".to_string());
        let scaling = match &value {
            _ if is_none => json!({}),
            CloudParamValue::Number(number) => json!({ "maxInstanceCount": number }),
            CloudParamValue::Word(word) => json!({ "maxInstanceCount": word }),
        };
        let answer = self
            .patch_service(
                &[("value", shown_current.clone())],
                "template.scaling.maxInstanceCount",
                &json!({ "template": { "scaling": scaling } }),
            )
            .await?;
        let pinned = read_array(Some(&service), "traffic")
            .iter()
            .filter_map(Value::as_object)
            .any(|entry| {
                read_string(Some(entry), "type") != Some("TRAFFIC_TARGET_ALLOCATION_TYPE_LATEST")
                    && read_integer(Some(entry), "percent").unwrap_or(0) > 0
            });
        let poll = Self::run_operation_url(&answer);
        let followed = self.follow(answer, poll, "run.operations.get").await?;
        let mut lines = vec![
            format!(
                "Cloud Run service {name} ({}): maximum instances {}, in a new revision.",
                self.run.part("location"),
                arrow(&shown_current, &value)
            ),
            self.api_call(&format!(
                "updateMask=template.scaling.maxInstanceCount{}",
                if is_none {
                    ", cleared".to_string()
                } else {
                    format!(", maxInstanceCount={value}")
                }
            )),
            followed,
        ];
        if pinned {
            lines.push(
                "Its traffic goes to a named revision rather than the latest, so the new revision serves no traffic until traffic moves to it."
                    .to_string(),
            );
        }
        Ok(CloudChangeOutcome { lines })
    }

    async fn roll_back_cloud_run(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let service = self.read_service().await?;
        self.run
            .check_required_tag(Some(&read_labels(Some(&service), "labels")))?;
        let latest_ready = short_revision_name(
            read_string(Some(&service), "latestReadyRevision").unwrap_or_default(),
        );
        let mut serving: Vec<(String, i64)> = read_array(Some(&service), "trafficStatuses")
            .iter()
            .filter_map(Value::as_object)
            .map(|entry| {
                let revision = if read_string(Some(entry), "type")
                    == Some("TRAFFIC_TARGET_ALLOCATION_TYPE_LATEST")
                {
                    latest_ready.clone()
                } else {
                    short_revision_name(read_string(Some(entry), "revision").unwrap_or_default())
                };
                (revision, read_integer(Some(entry), "percent").unwrap_or(0))
            })
            .filter(|(revision, percent)| !revision.is_empty() && *percent > 0)
            .collect();
        serving.sort_by_key(|entry| std::cmp::Reverse(entry.1));
        let current = serving
            .first()
            .map_or_else(|| latest_ready.clone(), |(revision, _)| revision.clone());
        if current.is_empty() {
            return self.run.refuse(format!(
                "no revision of the Cloud Run service {name} serves traffic, so there is nothing to roll back from, and nothing was changed"
            ));
        }
        let mut revisions: Vec<(String, i64)> = Vec::new();
        let mut page_token: Option<String> = None;
        let list_url = format!("{}/revisions", self.service_url());
        for _ in 0..MAX_GCP_LIST_PAGES {
            let mut query: Vec<(&str, &str)> = vec![("pageSize", "100")];
            if let Some(token) = &page_token {
                query.push(("pageToken", token));
            }
            let list = self
                .read(
                    "for the Cloud Run service's revisions (run.revisions.list)",
                    &list_url,
                    "run.revisions.list",
                    &query,
                )
                .await?;
            for entry in read_array(Some(&list), "revisions")
                .iter()
                .filter_map(Value::as_object)
            {
                revisions.push((
                    short_revision_name(read_string(Some(entry), "name").unwrap_or_default()),
                    created_ms(entry, "createTime"),
                ));
            }
            page_token = read_string(Some(&list), "nextPageToken")
                .filter(|token| !token.is_empty())
                .map(str::to_string);
            if page_token.is_none() {
                break;
            }
        }
        let target = match self.run.command.flags.get("to") {
            Some(to) => {
                let word = short_revision_name(&to.to_string());
                if !revisions.iter().any(|(revision, _)| *revision == word) {
                    return self.run.refuse(format!(
                        "--to {to} is not a revision of the Cloud Run service {name}, so nothing was changed"
                    ));
                }
                if word == current {
                    return self.run.refuse(format!(
                        "the Cloud Run service {name} already sends its traffic to {word}, so nothing was changed"
                    ));
                }
                word
            }
            None => {
                let created = revisions
                    .iter()
                    .find(|(revision, _)| *revision == current)
                    .map_or(0, |(_, created)| *created);
                let mut older: Vec<&(String, i64)> = revisions
                    .iter()
                    .filter(|(revision, revision_created)| {
                        *revision != current && *revision_created < created
                    })
                    .collect();
                older.sort_by_key(|(_, created)| std::cmp::Reverse(*created));
                match older.first() {
                    Some((revision, _)) => revision.clone(),
                    None => {
                        return self.run.refuse(format!(
                            "the Cloud Run service {name} has no revision older than {current}, so there is nothing to roll back to"
                        ))
                    }
                }
            }
        };
        let answer = self
            .patch_service(
                &[("version", current.clone())],
                "traffic",
                &json!({
                    "traffic": [{
                        "type": "TRAFFIC_TARGET_ALLOCATION_TYPE_REVISION",
                        "revision": target,
                        "percent": 100
                    }]
                }),
            )
            .await?;
        let poll = Self::run_operation_url(&answer);
        let followed = self.follow(answer, poll, "run.operations.get").await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "Cloud Run service {name} ({}): traffic {} (100%). New deployments get no traffic until traffic moves back to the latest revision.",
                    self.run.part("location"),
                    arrow(&current, &target)
                ),
                self.api_call(&format!("updateMask=traffic, {target}=100%")),
                followed,
            ],
        })
    }

    // ---- App Engine -----------------------------------------------------------------------------

    fn app_engine_service_url(&self) -> String {
        format!(
            "{APPENGINE_API}/apps/{}/services/{}",
            self.project,
            self.name()
        )
    }

    fn app_engine_operation_url(operation: &Map<String, Value>) -> Option<String> {
        let name = read_string(Some(operation), "name").unwrap_or_default();
        is_app_engine_operation(name).then(|| format!("{APPENGINE_API}/{name}"))
    }

    async fn read_app_engine_service(&self) -> Result<Map<String, Value>, CloudError> {
        let name = self.name();
        self.read(
            &format!("about the App Engine service {name} (appengine.services.get)"),
            &self.app_engine_service_url(),
            "appengine.services.get",
            &[],
        )
        .await
    }

    /// The version that serves all of the service's traffic, or a refusal (`soleServingVersion`).
    fn sole_serving_version(&self, service: &Map<String, Value>) -> Result<String, CloudError> {
        let name = self.name();
        let serving: Vec<String> = read_object(read_object(Some(service), "split"), "allocations")
            .into_iter()
            .flatten()
            .filter(|(_, share)| share.as_f64().is_some_and(|share| share > 0.0))
            .map(|(version, _)| version.clone())
            .collect();
        match serving.as_slice() {
            [] => self.run.refuse(format!(
                "no version of the App Engine service {name} serves its traffic, so nothing was changed"
            )),
            [only] => Ok(only.clone()),
            many => self.run.refuse(format!(
                "the App Engine service {name} splits its traffic between {} versions ({}): a person decides where split traffic goes, so nothing was changed",
                many.len(),
                many.join(", ")
            )),
        }
    }

    async fn roll_back_app_engine(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let service = self.read_app_engine_service().await?;
        self.run
            .check_required_tag(Some(&read_labels(Some(&service), "labels")))?;
        let current = self.sole_serving_version(&service)?;
        let mut versions: Vec<(String, bool, i64)> = Vec::new();
        let mut page_token: Option<String> = None;
        let list_url = format!("{}/versions", self.app_engine_service_url());
        for _ in 0..MAX_GCP_LIST_PAGES {
            let mut query: Vec<(&str, &str)> = vec![("view", "BASIC"), ("pageSize", "100")];
            if let Some(token) = &page_token {
                query.push(("pageToken", token));
            }
            let list = self
                .read(
                    "for the App Engine service's versions (appengine.versions.list)",
                    &list_url,
                    "appengine.versions.list",
                    &query,
                )
                .await?;
            for entry in read_array(Some(&list), "versions")
                .iter()
                .filter_map(Value::as_object)
            {
                versions.push((
                    read_string(Some(entry), "id")
                        .unwrap_or_default()
                        .to_string(),
                    read_string(Some(entry), "servingStatus") == Some("SERVING"),
                    created_ms(entry, "createTime"),
                ));
            }
            page_token = read_string(Some(&list), "nextPageToken")
                .filter(|token| !token.is_empty())
                .map(str::to_string);
            if page_token.is_none() {
                break;
            }
        }
        let target = match self.run.command.flags.get("to") {
            Some(to) => {
                let word = to.to_string();
                let Some((_, serving, _)) = versions.iter().find(|(id, _, _)| *id == word) else {
                    return self.run.refuse(format!(
                        "--to {word} is not a version of the App Engine service {name}, so nothing was changed"
                    ));
                };
                if word == current {
                    return self.run.refuse(format!(
                        "the App Engine service {name} already sends its traffic to {word}, so nothing was changed"
                    ));
                }
                if !serving {
                    return self.run.refuse(format!(
                        "the version {word} of the App Engine service {name} is stopped, so it could not take the traffic, and nothing was changed"
                    ));
                }
                word
            }
            None => {
                let created = versions
                    .iter()
                    .find(|(id, _, _)| *id == current)
                    .map_or(0, |(_, _, created)| *created);
                let mut older: Vec<&(String, bool, i64)> = versions
                    .iter()
                    .filter(|(id, serving, version_created)| {
                        *id != current && *serving && *version_created < created
                    })
                    .collect();
                older.sort_by_key(|(_, _, created)| std::cmp::Reverse(*created));
                match older.first() {
                    Some((id, _, _)) => id.clone(),
                    None => {
                        return self.run.refuse(format!(
                            "the App Engine service {name} has no serving version older than {current}, so there is nothing to roll back to"
                        ))
                    }
                }
            }
        };
        let mut allocations = Map::new();
        allocations.insert(target.clone(), json!(1));
        let url = self.app_engine_service_url();
        let answer = self
            .change(
                &[("version", current.clone())],
                CloudHttpMethod::Patch,
                &url,
                &[("updateMask", "split")],
                Some(&json!({ "split": { "allocations": Value::Object(allocations) } })),
                "appengine.services.update",
            )
            .await?;
        let poll = Self::app_engine_operation_url(&answer);
        let followed = self
            .follow(answer, poll, "appengine.operations.get")
            .await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "App Engine service {name}: traffic {} (all of it). A new deployment serves no traffic until traffic moves to it.",
                    arrow(&current, &target)
                ),
                self.api_call(&format!("updateMask=split, {target}=1")),
                followed,
            ],
        })
    }

    async fn scale_app_engine(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let service = self.read_app_engine_service().await?;
        self.run
            .check_required_tag(Some(&read_labels(Some(&service), "labels")))?;
        let version_id = self.sole_serving_version(&service)?;
        let version_url = format!("{}/versions/{version_id}", self.app_engine_service_url());
        let version = self
            .read(
                &format!("about the version {version_id} of the App Engine service {name} (appengine.versions.get)"),
                &version_url,
                "appengine.versions.get",
                &[("view", "FULL")],
            )
            .await?;
        let manual = read_object(Some(&version), "manualScaling");
        let Some(current) = manual.and_then(|manual| read_integer(Some(manual), "instances"))
        else {
            return self.run.refuse(format!(
                "the version {version_id} of the App Engine service {name} scales on its own (automatic or basic scaling): its scaling settings are a person's to change, so nothing was changed"
            ));
        };
        let count = self.run.check_count(&bounds_of(
            current,
            "instance count",
            None,
            None,
            None,
            None,
        ))?;
        let answer = self
            .change(
                &[("count", current.to_string())],
                CloudHttpMethod::Patch,
                &version_url,
                &[("updateMask", "manualScaling.instances")],
                Some(&json!({ "manualScaling": { "instances": count } })),
                "appengine.versions.update",
            )
            .await?;
        let poll = Self::app_engine_operation_url(&answer);
        let followed = self
            .follow(answer, poll, "appengine.operations.get")
            .await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "App Engine service {name}, version {version_id}: instances {} (manual scaling).",
                    arrow(current, count)
                ),
                self.api_call(&format!("updateMask=manualScaling.instances, instances={count}")),
                followed,
            ],
        })
    }

    // ---- Cloud SQL ------------------------------------------------------------------------------

    async fn change_cloud_sql(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let operation = self.run.command.operation.name;
        let url = format!("{SQLADMIN_API}/projects/{}/instances/{name}", self.project);
        let instance = self
            .read(
                &format!("about the Cloud SQL instance {name} (cloudsql.instances.get)"),
                &url,
                "cloudsql.instances.get",
                &[],
            )
            .await?;
        let settings = read_object(Some(&instance), "settings").cloned();
        self.run
            .check_required_tag(Some(&read_labels(settings.as_ref(), "userLabels")))?;
        let state = read_string(Some(&instance), "state")
            .unwrap_or_default()
            .to_string();
        let never = read_string(settings.as_ref(), "activationPolicy") == Some("NEVER");
        if state != "RUNNABLE" || never {
            return self.run.refuse(format!(
                "the Cloud SQL instance {name} is {}, and cloud {operation} needs it running (RUNNABLE), so nothing was changed",
                if never {
                    "stopped".to_string()
                } else if state.is_empty() {
                    "in an unknown state".to_string()
                } else {
                    state.clone()
                }
            ));
        }
        let failover = operation == "fail-over-database";
        let zone = read_string(Some(&instance), "gceZone")
            .unwrap_or_default()
            .to_string();
        let answer = if failover {
            let availability =
                read_string(settings.as_ref(), "availabilityType").unwrap_or_default();
            if availability != "REGIONAL" {
                return self.run.refuse(format!(
                    "the Cloud SQL instance {name} is not highly available (its availability type is {}), so it has no standby to fail over to, and nothing was changed",
                    if availability.is_empty() { "ZONAL" } else { availability }
                ));
            }
            let mut context = json!({ "kind": "sql#failoverContext" });
            if let (Some(version), Some(object)) = (
                read_integer(settings.as_ref(), "settingsVersion"),
                context.as_object_mut(),
            ) {
                object.insert("settingsVersion".into(), Value::String(version.to_string()));
            }
            let replaced: Vec<(&str, String)> = if zone.is_empty() {
                Vec::new()
            } else {
                vec![("primary", zone.clone())]
            };
            self.change(
                &replaced,
                CloudHttpMethod::Post,
                &format!("{url}/failover"),
                &[],
                Some(&json!({ "failoverContext": context })),
                "cloudsql.instances.failover",
            )
            .await?
        } else {
            self.change(
                &[],
                CloudHttpMethod::Post,
                &format!("{url}/restart"),
                &[],
                None,
                "cloudsql.instances.restart",
            )
            .await?
        };
        let operation_name = read_string(Some(&answer), "name")
            .unwrap_or_default()
            .to_string();
        let poll = is_operation_name(&operation_name).then(|| {
            format!(
                "{SQLADMIN_API}/projects/{}/operations/{operation_name}",
                self.project
            )
        });
        let secondary =
            read_string(Some(&instance), "secondaryGceZone").filter(|zone| !zone.is_empty());
        let followed = self.follow(answer, poll, "cloudsql.instances.get").await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                if failover {
                    format!(
                        "Cloud SQL instance {name}: failing over from its primary zone{} to its standby{}.",
                        if zone.is_empty() { String::new() } else { format!(" {zone}") },
                        secondary.map_or_else(String::new, |zone| format!(" in {zone}"))
                    )
                } else {
                    format!("Cloud SQL instance {name}: restarting; connections drop while it restarts.")
                },
                self.api_call(if failover {
                    "POST failover"
                } else {
                    "POST restart"
                }),
                followed,
            ],
        })
    }
}
