//! Each catalog change on each kind of Azure resource, as the ONE Azure Resource Manager call it
//! maps to, after the reads that decide whether it may run and what it replaces (Node's
//! `AzureCloud.change` and `AzureChange` in `Executors/Cloud/AzureOperations.ts`).
//!
//! Who it signs as: with `ONEUPTIME_AI_AZURE_WRITE_IDENTITY` set, a change - its reads and its
//! call - runs as that write identity, with a token the agent asks for that one change; a dry run
//! reads as the agent's own identity, which can change nothing. Without it, the agent's own
//! identity makes the change.

use super::azure::{
    arm_request, describe_identity, own_token, write_token, ArmAnswer, ArmClient, ArmRequest,
};
use super::http::{
    read_array, read_integer, read_object, read_string, shorten_cloud_text, CloudHttpMethod,
};
use super::run::{
    arrow, bounds_of, CloudChangeOutcome, CloudCommandRun, CloudError,
    DEFAULT_CLOUD_POLL_INTERVAL_MS, MAX_CLOUD_POLLS, MAX_CLOUD_POLL_INTERVAL_MS,
};
use super::settings::{describe_azure_write_identity_elsewhere, RESOURCE_AI_CLOUD_OPERATIONS_ENV};
use ou_config::EnvSource;
use ou_resource_policy::cloud_catalog::with_cloud_article;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// The api-version each kind is read and changed with (`ARM_API_VERSIONS`).
fn api_version_of(kind: &str) -> &'static str {
    match kind {
        "app-service" | "app-service-plan" => "2023-12-01",
        "container-app" => "2024-03-01",
        "container-group" => "2023-05-01",
        "virtual-machine" | "vm-scale-set" => "2024-07-01",
        "postgresql-flexible-server" => "2022-12-01",
        "mysql-flexible-server" => "2023-12-30",
        "sql-failover-group" => "2021-11-01",
        _ => "2023-12-01",
    }
}

/// The most pages of a Container App's revisions read (`MAX_ARM_LIST_PAGES`).
pub const MAX_ARM_LIST_PAGES: usize = 10;

/// String tags of an ARM resource (`readArmTags`).
pub fn read_arm_tags(resource: Option<&Map<String, Value>>) -> BTreeMap<String, String> {
    read_object(resource, "tags")
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), value.to_string())))
        .collect()
}

/// The power state of a VM from its instance view ("running", "deallocated", ...)
/// (`readVmPowerState`).
pub fn read_vm_power_state(vm: Option<&Map<String, Value>>) -> String {
    let view = read_object(read_object(vm, "properties"), "instanceView");
    read_array(view, "statuses")
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|status| read_string(Some(status), "code"))
        .find_map(|code| code.strip_prefix("PowerState/"))
        .map(str::to_lowercase)
        .unwrap_or_default()
}

/// A container group's state from its instance view, lowercased (`readContainerGroupState`).
pub fn read_container_group_state(group: Option<&Map<String, Value>>) -> String {
    read_string(
        read_object(read_object(group, "properties"), "instanceView"),
        "state",
    )
    .unwrap_or_default()
    .to_lowercase()
}

/// `/providers/microsoft.sql/servers/<name>` at the end of an id, in any case
/// (`SQL_SERVER_ID_PATTERN`).
fn is_sql_server_id(id: &str) -> bool {
    let lower = id.to_lowercase();
    lower
        .rsplit_once("/providers/microsoft.sql/servers/")
        .is_some_and(|(_, name)| !name.is_empty() && !name.contains('/'))
}

/// A revision of a Container App, as its list reads it.
#[derive(Debug, Clone)]
struct Revision {
    name: String,
    created_ms: i64,
    active: bool,
    weight: i64,
}

/// One Azure change: its token, its reads, its call and the operation it starts (`AzureChange`).
pub struct AzureChange<'a> {
    run: &'a mut CloudCommandRun,
    token: String,
    identity: String,
    describe_missing: String,
    subscription_id: String,
    /// Why the write scope refuses another target the change must touch, or `None`.
    check_target: &'a (dyn Fn(&str) -> Option<String> + Sync),
    api_version: &'static str,
}

impl std::fmt::Debug for AzureChange<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AzureChange")
            .field("identity", &self.identity)
            .field("subscription_id", &self.subscription_id)
            .finish_non_exhaustive()
    }
}

impl<'a> AzureChange<'a> {
    /// The change's identity and token (`AzureCloud.change`): the write identity's for a change
    /// when there is one, the agent's own otherwise and for a dry run.
    pub async fn new(
        run: &'a mut CloudCommandRun,
        env: &EnvSource,
        subscription_id: &str,
        check_target: &'a (dyn Fn(&str) -> Option<String> + Sync),
    ) -> Result<AzureChange<'a>, CloudError> {
        let operation = run.command.operation.name;
        let kind_name = run.kind_name();
        let granted_when = format!(
            "the setup command's role grants it when {operation} is in {RESOURCE_AI_CLOUD_OPERATIONS_ENV} (cloud {operation} on {} needs {}).",
            with_cloud_article(kind_name),
            run.command.kind_spec.permissions.join(", ")
        );
        let write_identity = if run.dry_run {
            None
        } else {
            run.settings.azure_write_identity.clone()
        };
        // The executor refuses these before a change runs; here again, so a write identity the
        // agent will not use can never become its own.
        if !run.dry_run {
            if let Some(problem) = run.settings.azure_write_identity_problem.clone() {
                return run.refuse(problem);
            }
        }
        if let Some(elsewhere) = write_identity
            .as_ref()
            .and_then(|identity| describe_azure_write_identity_elsewhere(identity, subscription_id))
        {
            return run.refuse(elsewhere);
        }
        let shown = run.shown_resource_id();
        let (token, identity, describe_missing) = match write_identity {
            Some(write) => {
                let answer = write_token(run, env, &write).await.map_err(|error| {
                    run.read_failed(
                        &format!(
                            "to sign in as the write identity {} for this change",
                            write.name
                        ),
                        error,
                    )
                })?;
                (
                    answer.token,
                    format!(
                        "the write identity {}, signed in for this change",
                        write.name
                    ),
                    format!(
                        "The write identity {} lacks {{permission}} on {shown}: {granted_when}",
                        write.name
                    ),
                )
            }
            None => {
                let answer = own_token(run, env).await.map_err(|error| {
                    run.read_failed("to sign the agent in (its managed identity)", error)
                })?;
                let identity = describe_identity(env);
                (
                    answer.token,
                    identity.clone(),
                    format!("The agent's identity ({identity}) lacks {{permission}} on {shown}: {granted_when}"),
                )
            }
        };
        let api_version = api_version_of(
            run.command
                .resource
                .as_ref()
                .and_then(|resource| resource.kind)
                .unwrap_or_default(),
        );
        Ok(AzureChange {
            run,
            token,
            identity,
            describe_missing,
            subscription_id: subscription_id.to_string(),
            check_target,
            api_version,
        })
    }

    fn name(&self) -> String {
        self.run.part("name")
    }

    fn group(&self) -> String {
        self.run.part("resourceGroup")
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

    async fn request(&self, request: ArmRequest<'_>) -> Result<ArmAnswer, CloudError> {
        let missing = |permission: &str| self.describe_missing.replace("{permission}", permission);
        arm_request(
            self.run,
            &ArmClient {
                token: &self.token,
                identity_name: &self.identity,
                describe_missing_permission: &missing,
            },
            request,
        )
        .await
    }

    /// A read of the resource (and a suffix) before the change (`get`).
    async fn get(
        &self,
        what: &str,
        permission: &str,
        suffix: &str,
        query: &[(&str, &str)],
    ) -> Result<ArmAnswer, CloudError> {
        let path = format!("{}{suffix}", self.run.resource_id());
        self.request(ArmRequest {
            method: CloudHttpMethod::Get,
            path: &path,
            api_version: Some(self.api_version),
            query,
            body: None,
            permission,
        })
        .await
        .map_err(|error| self.run.read_failed(what, error))
    }

    /// THE change call (`change`).
    async fn change(
        &mut self,
        replaced: &[(&str, String)],
        method: CloudHttpMethod,
        suffix: &str,
        permission: &str,
        body: Option<&Value>,
        path: Option<&str>,
    ) -> Result<ArmAnswer, CloudError> {
        self.run.begin_change(
            replaced
                .iter()
                .map(|(key, value)| ((*key).to_string(), value.clone()))
                .collect(),
        )?;
        let target = format!("{}{suffix}", path.unwrap_or(self.run.resource_id()));
        self.request(ArmRequest {
            method,
            path: &target,
            api_version: Some(self.api_version),
            query: &[],
            body,
            permission,
        })
        .await
        .map_err(|error| self.run.change_failed(error))
    }

    /// After a change Azure accepted: follow its long-running operation (Azure-AsyncOperation,
    /// else Location) until it ends or the budget does (`follow`). A failed operation fails the
    /// command - the change was made and did not work, so it is reported as one that ran.
    async fn follow(&self, answer: &ArmAnswer) -> Result<String, CloudError> {
        let async_url = answer
            .headers
            .get("azure-asyncoperation")
            .cloned()
            .unwrap_or_default();
        let location = answer.headers.get("location").cloned().unwrap_or_default();
        let url = if async_url.is_empty() {
            location
        } else {
            async_url.clone()
        };
        if answer.status != 202 && async_url.is_empty() {
            return Ok("Azure carried the change out.".to_string());
        }
        if url.is_empty() {
            return Ok(
                "Azure accepted the change and carries it out in the background.".to_string(),
            );
        }
        let now = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(self.run.runtime.now_ms())
            .unwrap_or_default();
        let interval = crate::framework::parse_retry_after(
            answer.headers.get("retry-after").map(String::as_str),
            now,
            1,
            u64::try_from(MAX_CLOUD_POLL_INTERVAL_MS / 1000).unwrap_or(10),
        )
        .map_or(DEFAULT_CLOUD_POLL_INTERVAL_MS, |wait| {
            i64::try_from(wait.as_millis()).unwrap_or(DEFAULT_CLOUD_POLL_INTERVAL_MS)
        });
        for _ in 0..MAX_CLOUD_POLLS {
            if !self.run.pause(interval).await {
                break;
            }
            let status = match self
                .request(ArmRequest {
                    method: CloudHttpMethod::Get,
                    path: &url,
                    api_version: None,
                    query: &[],
                    body: None,
                    permission: "the operation's status",
                })
                .await
            {
                Ok(status) => status,
                Err(error) => {
                    return Ok(format!(
                        "Azure accepted the change; the agent could not follow it ({error})."
                    ))
                }
            };
            if !async_url.is_empty() {
                let state = read_string(status.json.as_ref(), "status").unwrap_or_default();
                if state == "Succeeded" {
                    return Ok(
                        "Azure carried the change out (its operation succeeded).".to_string()
                    );
                }
                if state == "Failed" || state == "Canceled" {
                    let error = read_object(status.json.as_ref(), "error");
                    let message =
                        read_string(error, "message").filter(|message| !message.is_empty());
                    return Err(CloudError::Change {
                        message: format!(
                            "Azure accepted the change, then its operation {}{}.",
                            state.to_lowercase(),
                            message.map_or_else(String::new, |message| format!(
                                ": {}",
                                shorten_cloud_text(message)
                            ))
                        ),
                        answered: true,
                        timed_out: false,
                    });
                }
            } else if status.status != 202 {
                return Ok("Azure carried the change out.".to_string());
            }
        }
        Ok("Azure accepted the change and was still carrying it out when the agent stopped waiting; read the resource's state to see it finish.".to_string())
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
            "restart-service/app-service" => self.restart_app_service().await,
            "restart-service/container-app" => self.restart_container_app().await,
            "restart-service/container-group"
            | "start-instance/container-group"
            | "stop-instance/container-group" => self.change_container_group().await,
            "start-instance/virtual-machine"
            | "stop-instance/virtual-machine"
            | "reboot-instance/virtual-machine" => self.change_virtual_machine().await,
            "scale-out/app-service-plan"
            | "scale-in/app-service-plan"
            | "scale-out/vm-scale-set"
            | "scale-in/vm-scale-set" => self.scale_capacity().await,
            "reboot-instance/postgresql-flexible-server"
            | "reboot-instance/mysql-flexible-server" => self.restart_flexible_server().await,
            "roll-back-service/app-service" => self.swap_slot().await,
            "roll-back-service/container-app" => self.roll_back_container_app().await,
            "fail-over-database/sql-failover-group" => self.fail_over_sql_group().await,
            _ => self.run.refuse(format!(
                "the Azure Cloud AI agent has no implementation of cloud {operation} for {}",
                with_cloud_article(self.run.kind_name())
            )),
        }
    }

    // ---- App Service ----------------------------------------------------------------------------

    async fn restart_app_service(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let site = self
            .get(
                &format!("about the app {name} (Microsoft.Web/sites/read)"),
                "Microsoft.Web/sites/read",
                "",
                &[],
            )
            .await?;
        self.run
            .check_required_tag(Some(&read_arm_tags(site.json.as_ref())))?;
        let state =
            read_string(read_object(site.json.as_ref(), "properties"), "state").unwrap_or_default();
        if !state.is_empty() && state != "Running" {
            return self.run.refuse(format!(
                "the app {name} is {state}: restart-service restarts a running app, so nothing was changed"
            ));
        }
        let answer = self
            .change(
                &[],
                CloudHttpMethod::Post,
                "/restart",
                "Microsoft.Web/sites/restart/action",
                None,
                None,
            )
            .await?;
        let followed = self.follow(&answer).await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "App {name} (resource group {}): restarted on the version it runs now; requests may fail while its workers restart.",
                    self.group()
                ),
                self.api_call("POST restart"),
                followed,
            ],
        })
    }

    async fn swap_slot(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let slot = self
            .run
            .command
            .flags
            .get("slot")
            .map(ToString::to_string)
            .unwrap_or_default();
        if self.run.settings.required_tag.is_some()
            || self.run.settings.required_tag_problem.is_some()
        {
            let site = self
                .get(
                    &format!("for the tags of the app {name} (Microsoft.Web/sites/read)"),
                    "Microsoft.Web/sites/read",
                    "",
                    &[],
                )
                .await?;
            self.run
                .check_required_tag(Some(&read_arm_tags(site.json.as_ref())))?;
        }
        self.get(
            &format!("about the app's slot {slot} (Microsoft.Web/sites/slots/read)"),
            "Microsoft.Web/sites/slots/read",
            &format!("/slots/{slot}"),
            &[],
        )
        .await?;
        let body = json!({ "targetSlot": slot, "preserveVnet": true });
        let answer = self
            .change(
                &[],
                CloudHttpMethod::Post,
                "/slotsswap",
                "Microsoft.Web/sites/slotsswap/action",
                Some(&body),
                None,
            )
            .await?;
        let followed = self.follow(&answer).await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "App {name} (resource group {}): swapped its {slot} slot with production \u{2014} what ran in {slot} now serves production, and what served production is in {slot}.",
                    self.group()
                ),
                self.api_call(&format!("targetSlot={slot}, preserveVnet=true")),
                followed,
            ],
        })
    }

    // ---- Container Apps -------------------------------------------------------------------------

    async fn read_container_app(&self) -> Result<ArmAnswer, CloudError> {
        let name = self.name();
        self.get(
            &format!("about the Container App {name} (Microsoft.App/containerApps/read)"),
            "Microsoft.App/containerApps/read",
            "",
            &[],
        )
        .await
    }

    async fn restart_container_app(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let app = self.read_container_app().await?;
        self.run
            .check_required_tag(Some(&read_arm_tags(app.json.as_ref())))?;
        let revision = read_string(
            read_object(app.json.as_ref(), "properties"),
            "latestReadyRevisionName",
        )
        .unwrap_or_default()
        .to_string();
        if revision.is_empty() {
            return self.run.refuse(format!(
                "the Container App {name} has no ready revision to restart, so nothing was changed"
            ));
        }
        let answer = self
            .change(
                &[],
                CloudHttpMethod::Post,
                &format!("/revisions/{revision}/restart"),
                "Microsoft.App/containerApps/revisions/restart/action",
                None,
                None,
            )
            .await?;
        let followed = self.follow(&answer).await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "Container App {name} (resource group {}): restarted its latest ready revision, {revision}, on the image it runs now.",
                    self.group()
                ),
                self.api_call(&format!("revision {revision}")),
                followed,
            ],
        })
    }

    async fn roll_back_container_app(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let app = self.read_container_app().await?;
        self.run
            .check_required_tag(Some(&read_arm_tags(app.json.as_ref())))?;
        let configuration = read_object(
            read_object(app.json.as_ref(), "properties"),
            "configuration",
        );
        let mode = read_string(configuration, "activeRevisionsMode")
            .unwrap_or_default()
            .to_lowercase();
        if mode != "multiple" {
            return self.run.refuse(format!(
                "the Container App {name} runs in single revision mode, where only its latest revision serves traffic: switch it to multiple revision mode to roll back by traffic, so nothing was changed"
            ));
        }
        if read_object(configuration, "ingress").is_none() {
            return self.run.refuse(format!(
                "the Container App {name} has no ingress, so there is no traffic to move, and nothing was changed"
            ));
        }
        let mut revisions: Vec<Revision> = Vec::new();
        let mut next = format!("{}/revisions", self.run.resource_id());
        for _ in 0..MAX_ARM_LIST_PAGES {
            if next.is_empty() {
                break;
            }
            let is_url = next.starts_with("https://");
            let list = self
                .request(ArmRequest {
                    method: CloudHttpMethod::Get,
                    path: &next,
                    api_version: if is_url { None } else { Some(self.api_version) },
                    query: &[],
                    body: None,
                    permission: "Microsoft.App/containerApps/revisions/read",
                })
                .await
                .map_err(|error| {
                    self.run.read_failed(
                        "for the Container App's revisions (Microsoft.App/containerApps/revisions/read)",
                        error,
                    )
                })?;
            for entry in read_array(list.json.as_ref(), "value")
                .iter()
                .filter_map(Value::as_object)
            {
                let revision = read_object(Some(entry), "properties");
                let created = read_string(revision, "createdTime")
                    .and_then(|created| chrono::DateTime::parse_from_rfc3339(created).ok())
                    .map_or(0, |created| created.timestamp_millis());
                revisions.push(Revision {
                    name: read_string(Some(entry), "name")
                        .unwrap_or_default()
                        .to_string(),
                    created_ms: created,
                    active: revision.and_then(|revision| revision.get("active"))
                        == Some(&Value::Bool(true)),
                    weight: read_integer(revision, "trafficWeight").unwrap_or(0),
                });
            }
            next = read_string(list.json.as_ref(), "nextLink")
                .unwrap_or_default()
                .to_string();
        }
        let mut by_weight: Vec<&Revision> = revisions
            .iter()
            .filter(|revision| revision.weight > 0)
            .collect();
        by_weight.sort_by(|left, right| {
            right
                .weight
                .cmp(&left.weight)
                .then(right.created_ms.cmp(&left.created_ms))
        });
        let Some(current) = by_weight.first().copied().cloned() else {
            return self.run.refuse(format!(
                "no revision of the Container App {name} receives traffic, so there is nothing to roll back from, and nothing was changed"
            ));
        };
        let target = match self.run.command.flags.get("to") {
            Some(to) => {
                let to = to.to_string();
                let Some(target) = revisions
                    .iter()
                    .find(|revision| revision.name == to)
                    .cloned()
                else {
                    return self.run.refuse(format!(
                        "--to {to} is not a revision of the Container App {name}, so nothing was changed"
                    ));
                };
                if target.name == current.name {
                    return self.run.refuse(format!(
                        "the Container App {name} already sends its traffic to {}, so nothing was changed",
                        target.name
                    ));
                }
                target
            }
            None => {
                let mut older: Vec<&Revision> = revisions
                    .iter()
                    .filter(|revision| {
                        revision.created_ms < current.created_ms && revision.name != current.name
                    })
                    .collect();
                older.sort_by_key(|revision| std::cmp::Reverse(revision.created_ms));
                match older.first() {
                    Some(target) => (*target).clone(),
                    None => {
                        return self.run.refuse(format!(
                            "the Container App {name} has no revision older than {}, so there is nothing to roll back to",
                            current.name
                        ))
                    }
                }
            }
        };
        if !target.active {
            return self.run.refuse(format!(
                "the revision {} is inactive, so it cannot take traffic: activate it first, and nothing was changed",
                target.name
            ));
        }
        let body = json!({
            "properties": {
                "configuration": {
                    "ingress": { "traffic": [{ "revisionName": target.name, "weight": 100 }] }
                }
            }
        });
        let answer = self
            .change(
                &[("version", current.name.clone())],
                CloudHttpMethod::Patch,
                "",
                "Microsoft.App/containerApps/write",
                Some(&body),
                None,
            )
            .await?;
        let followed = self.follow(&answer).await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "Container App {name} (resource group {}): traffic {} (100%).",
                    self.group(),
                    arrow(&current.name, &target.name)
                ),
                self.api_call(&format!("traffic {}=100", target.name)),
                followed,
            ],
        })
    }

    // ---- Container Instances --------------------------------------------------------------------

    /// A container group's containers, restarted in place, started or stopped
    /// (`changeContainerGroup`).
    async fn change_container_group(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let operation = self.run.command.operation.name;
        let group = self
            .get(
                &format!("about the container group {name} (Microsoft.ContainerInstance/containerGroups/read)"),
                "Microsoft.ContainerInstance/containerGroups/read",
                "",
                &[],
            )
            .await?;
        self.run
            .check_required_tag(Some(&read_arm_tags(group.json.as_ref())))?;
        let state = read_container_group_state(group.json.as_ref());
        let needs = if operation == "start-instance" {
            "stopped"
        } else {
            "running"
        };
        if state != needs {
            return self.run.refuse(format!(
                "the container group {name} is {}, and cloud {operation} needs it {needs}, so nothing was changed",
                if state.is_empty() {
                    "in an unknown state"
                } else {
                    &state
                }
            ));
        }
        let action = match operation {
            "start-instance" => "start",
            "stop-instance" => "stop",
            _ => "restart",
        };
        let replaced: Vec<(&str, String)> = if operation == "restart-service" {
            Vec::new()
        } else {
            vec![("state", state.clone())]
        };
        let answer = self
            .change(
                &replaced,
                CloudHttpMethod::Post,
                &format!("/{action}"),
                &format!("Microsoft.ContainerInstance/containerGroups/{action}/action"),
                None,
                None,
            )
            .await?;
        let followed = self.follow(&answer).await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                if operation == "restart-service" {
                    format!(
                        "Container group {name} (resource group {}): restarting its containers in place. If the tag of an image it runs now points to a newer image, Azure pulls that one.",
                        self.group()
                    )
                } else {
                    format!(
                        "Container group {name} (resource group {}): {}{}.",
                        self.group(),
                        arrow(
                            &state,
                            if operation == "start-instance" {
                                "running"
                            } else {
                                "stopped"
                            }
                        ),
                        if operation == "stop-instance" {
                            " (stopped: its compute is released and no longer billed)"
                        } else {
                            ""
                        }
                    )
                },
                self.api_call(&format!("POST {action}")),
                followed,
            ],
        })
    }

    // ---- Virtual machines -----------------------------------------------------------------------

    async fn change_virtual_machine(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let operation = self.run.command.operation.name;
        let vm = self
            .get(
                &format!(
                    "about the virtual machine {name} (Microsoft.Compute/virtualMachines/read)"
                ),
                "Microsoft.Compute/virtualMachines/read",
                "",
                &[("$expand", "instanceView")],
            )
            .await?;
        self.run
            .check_required_tag(Some(&read_arm_tags(vm.json.as_ref())))?;
        let state = read_vm_power_state(vm.json.as_ref());
        let allowed: &[&str] = match operation {
            "start-instance" => &["deallocated", "stopped"],
            "stop-instance" => &["running", "stopped"],
            _ => &["running"],
        };
        if !allowed.contains(&state.as_str()) {
            return self.run.refuse(format!(
                "the virtual machine {name} is {}, and cloud {operation} needs it {}, so nothing was changed",
                if state.is_empty() {
                    "in an unknown power state"
                } else {
                    &state
                },
                allowed.join(" or ")
            ));
        }
        let action = match operation {
            "start-instance" => "start",
            "stop-instance" => "deallocate",
            _ => "restart",
        };
        let replaced: Vec<(&str, String)> = if operation == "reboot-instance" {
            Vec::new()
        } else {
            vec![("state", state.clone())]
        };
        let answer = self
            .change(
                &replaced,
                CloudHttpMethod::Post,
                &format!("/{action}"),
                &format!("Microsoft.Compute/virtualMachines/{action}/action"),
                None,
                None,
            )
            .await?;
        let followed = self.follow(&answer).await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                if operation == "reboot-instance" {
                    format!(
                        "Virtual machine {name} (resource group {}): restarting.",
                        self.group()
                    )
                } else {
                    format!(
                        "Virtual machine {name} (resource group {}): {}{}.",
                        self.group(),
                        arrow(
                            &state,
                            if operation == "start-instance" {
                                "running"
                            } else {
                                "deallocated"
                            }
                        ),
                        if operation == "stop-instance" {
                            " (deallocated: its compute is released and no longer billed)"
                        } else {
                            ""
                        }
                    )
                },
                self.api_call(&format!("POST {action}")),
                followed,
            ],
        })
    }

    // ---- Instance counts ------------------------------------------------------------------------

    async fn scale_capacity(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let is_plan = self
            .run
            .command
            .resource
            .as_ref()
            .and_then(|resource| resource.kind)
            == Some("app-service-plan");
        let read_permission = if is_plan {
            "Microsoft.Web/serverfarms/read"
        } else {
            "Microsoft.Compute/virtualMachineScaleSets/read"
        };
        let resource = self
            .get(
                &format!(
                    "about the {} {name} ({read_permission})",
                    self.run.kind_name()
                ),
                read_permission,
                "",
                &[],
            )
            .await?;
        self.run
            .check_required_tag(Some(&read_arm_tags(resource.json.as_ref())))?;
        let sku = read_object(resource.json.as_ref(), "sku").cloned();
        let current = read_integer(sku.as_ref(), "capacity");
        let (Some(current), Some(sku)) = (current, sku) else {
            return self.run.refuse(format!(
                "Azure described the {} {name} without its instance count, so nothing was changed",
                self.run.kind_name()
            ));
        };
        let tier_limit = if is_plan {
            read_integer(
                read_object(resource.json.as_ref(), "properties"),
                "maximumNumberOfWorkers",
            )
        } else {
            None
        };
        let doubled = current * 2;
        let mut bounds = bounds_of(current, "instance count", None, None, None, None);
        if let Some(limit) = tier_limit.filter(|limit| *limit > 0 && *limit < doubled) {
            bounds.maximum = limit;
            bounds.maximum_source = "the most workers its pricing tier allows".to_string();
        }
        let count = self.run.check_count(&bounds)?;
        let mut new_sku = sku;
        new_sku.insert("capacity".into(), json!(count));
        let body = json!({ "sku": Value::Object(new_sku) });
        let answer = self
            .change(
                &[("count", current.to_string())],
                CloudHttpMethod::Patch,
                "",
                if is_plan {
                    "Microsoft.Web/serverfarms/write"
                } else {
                    "Microsoft.Compute/virtualMachineScaleSets/write"
                },
                Some(&body),
                None,
            )
            .await?;
        let followed = self.follow(&answer).await?;
        let mut lines = vec![
            format!(
                "{} {name} (resource group {}): instance count {}.",
                if is_plan {
                    "App Service plan"
                } else {
                    "VM scale set"
                },
                self.group(),
                arrow(current, count)
            ),
            self.api_call(&format!("sku.capacity={count}")),
            followed,
        ];
        if !is_plan {
            lines.push(
                "An autoscale setting on the scale set may change the count again.".to_string(),
            );
        }
        Ok(CloudChangeOutcome { lines })
    }

    // ---- Flexible servers -----------------------------------------------------------------------

    async fn restart_flexible_server(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let is_postgres = self
            .run
            .command
            .resource
            .as_ref()
            .and_then(|resource| resource.kind)
            == Some("postgresql-flexible-server");
        let namespace = if is_postgres {
            "Microsoft.DBforPostgreSQL"
        } else {
            "Microsoft.DBforMySQL"
        };
        let server = self
            .get(
                &format!("about the server {name} ({namespace}/flexibleServers/read)"),
                &format!("{namespace}/flexibleServers/read"),
                "",
                &[],
            )
            .await?;
        self.run
            .check_required_tag(Some(&read_arm_tags(server.json.as_ref())))?;
        let state = read_string(read_object(server.json.as_ref(), "properties"), "state")
            .unwrap_or_default();
        if state != "Ready" {
            return self.run.refuse(format!(
                "the server {name} is {}, and a restart needs it Ready, so nothing was changed",
                if state.is_empty() {
                    "in an unknown state"
                } else {
                    state
                }
            ));
        }
        let body = if is_postgres {
            json!({ "restartWithFailover": false })
        } else {
            json!({ "restartWithFailover": "Disabled" })
        };
        let answer = self
            .change(
                &[],
                CloudHttpMethod::Post,
                "/restart",
                &format!("{namespace}/flexibleServers/restart/action"),
                Some(&body),
                None,
            )
            .await?;
        let followed = self.follow(&answer).await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "{} flexible server {name} (resource group {}): restarting in place, without failover; connections drop while it restarts.",
                    if is_postgres { "PostgreSQL" } else { "MySQL" },
                    self.group()
                ),
                self.api_call("POST restart, no failover"),
                followed,
            ],
        })
    }

    // ---- SQL failover groups --------------------------------------------------------------------

    async fn fail_over_sql_group(&mut self) -> Result<CloudChangeOutcome, CloudError> {
        let name = self.name();
        let group = self
            .get(
                &format!(
                    "about the failover group {name} (Microsoft.Sql/servers/failoverGroups/read)"
                ),
                "Microsoft.Sql/servers/failoverGroups/read",
                "",
                &[],
            )
            .await?;
        self.run
            .check_required_tag(Some(&read_arm_tags(group.json.as_ref())))?;
        let properties = read_object(group.json.as_ref(), "properties");
        let role = read_string(properties, "replicationRole")
            .unwrap_or_default()
            .to_string();
        let server = self.run.part("server");
        let partner_id = read_array(properties, "partnerServers")
            .iter()
            .filter_map(Value::as_object)
            .next()
            .and_then(|partner| read_string(Some(partner), "id"))
            .unwrap_or_default()
            .to_string();
        let partner_name = partner_id
            .rsplit_once('/')
            .map_or(partner_id.as_str(), |(_, name)| name)
            .to_string();
        let mut target = self.run.resource_id().to_string();
        let (primary, standby) = match role.as_str() {
            "Secondary" => (partner_name, server),
            "Primary" => {
                // A failover is asked of the secondary's side of the group: the same group, under
                // the partner server.
                let in_subscription = partner_id
                    .to_lowercase()
                    .starts_with(&format!("/subscriptions/{}/", self.subscription_id));
                if !in_subscription || !is_sql_server_id(&partner_id) {
                    let shown = ou_resource_policy::core::utf16_prefix(&partner_id, 200).to_lowercase();
                    return self.run.refuse(format!(
                        "the failover group {name}'s partner server is not in this subscription ({}), so the agent cannot fail it over, and nothing was changed",
                        if shown.is_empty() { "none".to_string() } else { shown }
                    ));
                }
                target = format!("{partner_id}/failoverGroups/{name}");
                if let Some(scope) = (self.check_target)(&target.to_lowercase()) {
                    return self.run.refuse(scope);
                }
                (server, partner_name)
            }
            _ => {
                return self.run.refuse(format!(
                    "the failover group {name} is in no replication role the agent knows ({}), so nothing was changed",
                    if role.is_empty() { "none" } else { &role }
                ))
            }
        };
        let replaced: Vec<(&str, String)> = if primary.is_empty() {
            Vec::new()
        } else {
            vec![("primary", primary.clone())]
        };
        let answer = self
            .change(
                &replaced,
                CloudHttpMethod::Post,
                "/failover",
                "Microsoft.Sql/servers/failoverGroups/failover/action",
                None,
                Some(&target),
            )
            .await?;
        let followed = self.follow(&answer).await?;
        Ok(CloudChangeOutcome {
            lines: vec![
                format!(
                    "SQL failover group {name}: failing over from its primary server {} to {} (a planned failover, without data loss).",
                    if primary.is_empty() { "(unknown)" } else { &primary },
                    if standby.is_empty() { "its partner" } else { &standby }
                ),
                self.api_call(&format!("POST failover on {}", target.to_lowercase())),
                followed,
            ],
        })
    }
}
