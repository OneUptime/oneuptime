//! Off-hours schedules and savings changes on a test database, against a fake cloud: what
//! a schedule stops when working hours end, what it starts again when they begin, the
//! stops the release before left standing, and the owners told when a stop cannot be
//! started again. Each test checks what was written and what the cloud was asked.

use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::cloud_savings::aws::{external_id_for_project, AwsKeys};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::runner::Engine;
use ou_domain_core::cloud_savings::scheduler::load_schedule;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-savings-test-secret";
const AWS_ACCOUNT: &str = "123456789012";
const SUBSCRIPTION: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
const GCP_PROJECT: &str = "office-dev-1";

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------
// The fake cloud
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    fields: HashMap<String, String>,
    /// The body as JSON, when it is (Azure's and Google's writes).
    json: Value,
}

/// An EBS volume, as DescribeVolumes answers it.
#[derive(Debug, Clone)]
struct Volume {
    status: String,
    volume_type: String,
    size: i64,
    iops: i64,
    throughput: i64,
    zone: String,
    tags: Vec<(String, String)>,
}

#[derive(Default)]
struct FakeCloud {
    seen: Mutex<Vec<Seen>>,
    /// The external id the role trusts; `None` trusts any.
    trusted_external_id: Mutex<Option<String>>,
    ec2: Mutex<HashMap<String, String>>,
    /// An instance's type; "t3.micro" when not set.
    ec2_types: Mutex<HashMap<String, String>>,
    /// The instance type EC2 will not make: refused as InvalidParameterValue.
    refused_type: Mutex<Option<String>>,
    /// Why EC2 starts no instance now: the error's status, code and message.
    start_refused: Mutex<Option<(StatusCode, &'static str, &'static str)>>,
    /// Whether Azure and Google Cloud have no room: they take a start, and the machine stays off.
    no_room: Mutex<bool>,
    volumes: Mutex<HashMap<String, Volume>>,
    /// A snapshot's state: "pending", "completed".
    snapshots: Mutex<HashMap<String, String>>,
    /// An Elastic IP's allocation id: its address, and the instance it is associated with.
    addresses: Mutex<HashMap<String, (String, Option<String>)>>,
    rds: Mutex<HashMap<String, String>>,
    /// A database's class; "db.t3.micro" when not set.
    rds_classes: Mutex<HashMap<String, String>>,
    azure: Mutex<HashMap<String, String>>,
    /// A VM's size, by its lowercased ARM id.
    azure_sizes: Mutex<HashMap<String, String>>,
    /// Disks, snapshots and public IPs, by lowercased ARM id: as Azure answers them.
    arm: Mutex<HashMap<String, Value>>,
    gcp: Mutex<HashMap<String, String>>,
    /// An instance's machine type, by its path; "e2-medium" when not set.
    gcp_types: Mutex<HashMap<String, String>>,
    /// Disks, snapshots, addresses and images, by path: as Compute Engine answers them.
    compute: Mutex<HashMap<String, Value>>,
    /// If set, `StartInstances` refuses only when the instance currently has the named type.
    start_refused_for_type: Mutex<Option<(String, StatusCode, &'static str, &'static str)>>,
}

impl FakeCloud {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().clone()
    }

    /// The AWS actions asked, in order: "ec2:StopInstances", "sts:AssumeRole", ...
    fn aws_actions(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .filter_map(|s| {
                let service = s.path.strip_prefix("/aws/")?.split('/').next()?.to_string();
                Some(format!("{service}:{}", s.fields.get("Action")?))
            })
            .collect()
    }

    /// What each AWS request of `action` asked, but `Action` and `Version`.
    fn aws_asked(&self, action: &str) -> Vec<HashMap<String, String>> {
        self.seen()
            .into_iter()
            .filter(|s| s.fields.get("Action").map(String::as_str) == Some(action))
            .map(|mut s| {
                s.fields.remove("Action");
                s.fields.remove("Version");
                s.fields
            })
            .collect()
    }

    /// The Azure and Google calls that change something: "POST /azure/.../deallocate".
    fn writes(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .filter(|s| {
                s.method == "POST" && (s.path.starts_with("/azure/") || s.path.starts_with("/gcp/"))
            })
            .map(|s| format!("{} {}", s.method, s.path))
            .collect()
    }

    /// Every Azure and Google call but a read, with its body: ("PUT /azure/...", body).
    fn changes_asked(&self) -> Vec<(String, Value)> {
        self.seen()
            .into_iter()
            .filter(|s| {
                s.method != "GET" && (s.path.starts_with("/azure/") || s.path.starts_with("/gcp/"))
            })
            .map(|s| (format!("{} {}", s.method, s.path), s.json))
            .collect()
    }
}

fn xml(status: StatusCode, body: String) -> Response {
    (status, [("content-type", "text/xml")], body).into_response()
}

fn aws_error(status: StatusCode, code: &str, message: &str) -> Response {
    xml(
        status,
        format!("<ErrorResponse><Error><Type>Sender</Type><Code>{code}</Code><Message>{message}</Message></Error><RequestId>r</RequestId></ErrorResponse>"),
    )
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn not_found_json() -> Response {
    json_response(
        StatusCode::NOT_FOUND,
        json!({"error": {"code": "ResourceNotFound", "message": "not found"}}),
    )
}

async fn handle(
    State(fake): State<Arc<FakeCloud>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let fields: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
    let body_json: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    fake.seen.lock().push(Seen {
        method: method.to_string(),
        path: path.clone(),
        fields: fields.clone(),
        json: body_json.clone(),
    });
    let action = fields.get("Action").cloned().unwrap_or_default();
    if path.starts_with("/aws/sts/") {
        let external_id = fields.get("ExternalId").cloned().unwrap_or_default();
        let trusted = fake.trusted_external_id.lock().clone();
        if trusted.is_some_and(|id| id != external_id) {
            return aws_error(
                StatusCode::FORBIDDEN,
                "AccessDenied",
                "User is not authorized to perform: sts:AssumeRole",
            );
        }
        return xml(
            StatusCode::OK,
            "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIASESSION</AccessKeyId><SecretAccessKey>session-secret</SecretAccessKey><SessionToken>session-token</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>".to_string(),
        );
    }
    if path.starts_with("/aws/ec2/") {
        return ec2(&fake, &action, &fields);
    }
    if path.starts_with("/aws/rds/") {
        return rds(&fake, &action, &fields);
    }
    if path.starts_with("/azure-login/") || path == "/gcp-token" {
        return json_response(
            StatusCode::OK,
            json!({"access_token": "fake-token", "expires_in": 3600}),
        );
    }
    if let Some(arm) = path.strip_prefix("/azure") {
        return azure(&fake, &method, arm, &body_json);
    }
    if let Some(rest) = path.strip_prefix("/gcp/") {
        return gcp(&fake, &method, rest, &body_json);
    }
    StatusCode::NOT_FOUND.into_response()
}

fn ec2(fake: &FakeCloud, action: &str, fields: &HashMap<String, String>) -> Response {
    let field = |key: &str| fields.get(key).cloned().unwrap_or_default();
    let instance_not_found = || {
        aws_error(
            StatusCode::BAD_REQUEST,
            "InvalidInstanceID.NotFound",
            "The instance ID does not exist",
        )
    };
    match action {
        "DescribeInstances" | "StopInstances" | "StartInstances" => {
            let id = field("InstanceId.1");
            let mut ec2 = fake.ec2.lock();
            let Some(state) = ec2.get(&id).cloned() else {
                return instance_not_found();
            };
            match action {
                "DescribeInstances" => {
                    let instance_type = fake
                        .ec2_types
                        .lock()
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| "t3.micro".to_string());
                    xml(
                        StatusCode::OK,
                        format!("<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>{id}</instanceId><instanceState><code>16</code><name>{state}</name></instanceState><instanceType>{instance_type}</instanceType></item></instancesSet></item></reservationSet></DescribeInstancesResponse>"),
                    )
                }
                "StopInstances" => {
                    ec2.insert(id, "stopped".to_string());
                    xml(StatusCode::OK, "<StopInstancesResponse/>".to_string())
                }
                _ => {
                    if let Some((ref refused_type, status, code, message)) =
                        *fake.start_refused_for_type.lock()
                    {
                        if fake.ec2_types.lock().get(&id).map(String::as_str)
                            == Some(refused_type.as_str())
                        {
                            return aws_error(status, code, message);
                        }
                    }
                    if let Some((status, code, message)) = *fake.start_refused.lock() {
                        return aws_error(status, code, message);
                    }
                    ec2.insert(id, "running".to_string());
                    xml(StatusCode::OK, "<StartInstancesResponse/>".to_string())
                }
            }
        }
        "ModifyInstanceAttribute" => {
            let id = field("InstanceId");
            let to = field("InstanceType.Value");
            match fake.ec2.lock().get(&id).map(String::as_str) {
                None => return instance_not_found(),
                Some("stopped") => {}
                Some(_) => {
                    return aws_error(
                        StatusCode::BAD_REQUEST,
                        "IncorrectInstanceState",
                        "The instance is not in the 'stopped' state.",
                    )
                }
            }
            if fake.refused_type.lock().as_deref() == Some(to.as_str()) {
                return aws_error(
                    StatusCode::BAD_REQUEST,
                    "InvalidParameterValue",
                    &format!("The instance type '{to}' is not supported in your requested Availability Zone."),
                );
            }
            fake.ec2_types.lock().insert(id, to);
            xml(
                StatusCode::OK,
                "<ModifyInstanceAttributeResponse><return>true</return></ModifyInstanceAttributeResponse>".to_string(),
            )
        }
        "DescribeVolumes" => {
            let id = field("VolumeId.1");
            let Some(volume) = fake.volumes.lock().get(&id).cloned() else {
                return aws_error(
                    StatusCode::BAD_REQUEST,
                    "InvalidVolume.NotFound",
                    "The volume does not exist.",
                );
            };
            let tags: String = volume
                .tags
                .iter()
                .map(|(key, value)| format!("<item><key>{key}</key><value>{value}</value></item>"))
                .collect();
            xml(
                StatusCode::OK,
                format!(
                    "<DescribeVolumesResponse><volumeSet><item><volumeId>{id}</volumeId><size>{}</size><availabilityZone>{}</availabilityZone><status>{}</status><attachmentSet/><volumeType>{}</volumeType><iops>{}</iops><throughput>{}</throughput><encrypted>false</encrypted><tagSet>{tags}</tagSet></item></volumeSet></DescribeVolumesResponse>",
                    volume.size, volume.zone, volume.status, volume.volume_type, volume.iops, volume.throughput
                ),
            )
        }
        "ModifyVolume" => {
            let id = field("VolumeId");
            let mut volumes = fake.volumes.lock();
            let Some(volume) = volumes.get_mut(&id) else {
                return aws_error(
                    StatusCode::BAD_REQUEST,
                    "InvalidVolume.NotFound",
                    "The volume does not exist.",
                );
            };
            volume.volume_type = field("VolumeType");
            if let Ok(iops) = field("Iops").parse() {
                volume.iops = iops;
            }
            if let Ok(throughput) = field("Throughput").parse() {
                volume.throughput = throughput;
            }
            xml(
                StatusCode::OK,
                "<ModifyVolumeResponse><volumeModification><modificationState>modifying</modificationState></volumeModification></ModifyVolumeResponse>".to_string(),
            )
        }
        "CreateSnapshot" => {
            let id = "snap-0f1a2b3c4d5e6f701".to_string();
            fake.snapshots
                .lock()
                .insert(id.clone(), "pending".to_string());
            xml(
                StatusCode::OK,
                format!("<CreateSnapshotResponse><snapshotId>{id}</snapshotId><volumeId>{}</volumeId><status>pending</status></CreateSnapshotResponse>", field("VolumeId")),
            )
        }
        "DescribeSnapshots" => {
            let id = field("SnapshotId.1");
            match fake.snapshots.lock().get(&id) {
                Some(state) => xml(
                    StatusCode::OK,
                    format!("<DescribeSnapshotsResponse><snapshotSet><item><snapshotId>{id}</snapshotId><status>{state}</status></item></snapshotSet></DescribeSnapshotsResponse>"),
                ),
                None => aws_error(
                    StatusCode::BAD_REQUEST,
                    "InvalidSnapshot.NotFound",
                    "The snapshot does not exist.",
                ),
            }
        }
        "DeleteVolume" => match fake.volumes.lock().remove(&field("VolumeId")) {
            Some(_) => xml(
                StatusCode::OK,
                "<DeleteVolumeResponse><return>true</return></DeleteVolumeResponse>".to_string(),
            ),
            None => aws_error(
                StatusCode::BAD_REQUEST,
                "InvalidVolume.NotFound",
                "The volume does not exist.",
            ),
        },
        "CreateVolume" => {
            let id = "vol-0e1d2c3b4a5968701".to_string();
            fake.volumes.lock().insert(
                id.clone(),
                Volume {
                    status: "available".to_string(),
                    volume_type: field("VolumeType"),
                    size: 0,
                    iops: field("Iops").parse().unwrap_or(0),
                    throughput: field("Throughput").parse().unwrap_or(0),
                    zone: field("AvailabilityZone"),
                    tags: Vec::new(),
                },
            );
            xml(
                StatusCode::OK,
                format!("<CreateVolumeResponse><volumeId>{id}</volumeId><status>creating</status></CreateVolumeResponse>"),
            )
        }
        "DeleteSnapshot" => match fake.snapshots.lock().remove(&field("SnapshotId")) {
            Some(_) => xml(
                StatusCode::OK,
                "<DeleteSnapshotResponse><return>true</return></DeleteSnapshotResponse>"
                    .to_string(),
            ),
            None => aws_error(
                StatusCode::BAD_REQUEST,
                "InvalidSnapshot.NotFound",
                "The snapshot does not exist.",
            ),
        },
        "DescribeAddresses" => {
            let id = field("AllocationId.1");
            let Some((ip, instance)) = fake.addresses.lock().get(&id).cloned() else {
                return aws_error(
                    StatusCode::BAD_REQUEST,
                    "InvalidAllocationID.NotFound",
                    "The allocation ID does not exist",
                );
            };
            let association = instance
                .map(|instance| {
                    format!("<associationId>eipassoc-1</associationId><instanceId>{instance}</instanceId>")
                })
                .unwrap_or_default();
            xml(
                StatusCode::OK,
                format!("<DescribeAddressesResponse><addressesSet><item><publicIp>{ip}</publicIp><allocationId>{id}</allocationId>{association}<domain>vpc</domain></item></addressesSet></DescribeAddressesResponse>"),
            )
        }
        "ReleaseAddress" => match fake.addresses.lock().remove(&field("AllocationId")) {
            Some(_) => xml(
                StatusCode::OK,
                "<ReleaseAddressResponse><return>true</return></ReleaseAddressResponse>"
                    .to_string(),
            ),
            None => aws_error(
                StatusCode::BAD_REQUEST,
                "InvalidAllocationID.NotFound",
                "The allocation ID does not exist",
            ),
        },
        _ => aws_error(StatusCode::BAD_REQUEST, "InvalidAction", "unknown"),
    }
}

fn rds(fake: &FakeCloud, action: &str, fields: &HashMap<String, String>) -> Response {
    let id = fields
        .get("DBInstanceIdentifier")
        .cloned()
        .unwrap_or_default();
    let mut rds = fake.rds.lock();
    let Some(status) = rds.get(&id).cloned() else {
        return aws_error(StatusCode::NOT_FOUND, "DBInstanceNotFound", "not found");
    };
    match action {
        "DescribeDBInstances" => {
            let class = fake
                .rds_classes
                .lock()
                .get(&id)
                .cloned()
                .unwrap_or_else(|| "db.t3.micro".to_string());
            xml(
                StatusCode::OK,
                format!("<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance><DBInstanceIdentifier>{id}</DBInstanceIdentifier><DBInstanceStatus>{status}</DBInstanceStatus><PendingModifiedValues><DBInstanceStatus>x</DBInstanceStatus><DBInstanceClass>db.x</DBInstanceClass></PendingModifiedValues><DBInstanceClass>{class}</DBInstanceClass></DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>"),
            )
        }
        "StopDBInstance" => {
            rds.insert(id, "stopped".to_string());
            xml(StatusCode::OK, "<StopDBInstanceResponse/>".to_string())
        }
        "StartDBInstance" => {
            rds.insert(id, "available".to_string());
            xml(StatusCode::OK, "<StartDBInstanceResponse/>".to_string())
        }
        "ModifyDBInstance" => {
            let class = fields.get("DBInstanceClass").cloned().unwrap_or_default();
            fake.rds_classes.lock().insert(id.clone(), class);
            rds.insert(id, "modifying".to_string());
            xml(StatusCode::OK, "<ModifyDBInstanceResponse/>".to_string())
        }
        _ => aws_error(StatusCode::BAD_REQUEST, "InvalidAction", "unknown"),
    }
}

/// Azure: VMs by their power state and size; disks, snapshots and public IPs as kept.
fn azure(fake: &FakeCloud, method: &Method, arm: &str, body: &Value) -> Response {
    let key = arm.to_lowercase();
    let kept = ["/disks/", "/snapshots/", "/publicipaddresses/"]
        .iter()
        .any(|kind| key.contains(kind));
    if kept {
        let mut resources = fake.arm.lock();
        return match *method {
            Method::GET => match resources.get(&key) {
                Some(resource) => json_response(StatusCode::OK, resource.clone()),
                None => not_found_json(),
            },
            Method::PUT => {
                resources.insert(key, body.clone());
                json_response(StatusCode::CREATED, body.clone())
            }
            Method::DELETE => match resources.remove(&key) {
                Some(_) => StatusCode::OK.into_response(),
                None => not_found_json(),
            },
            _ => StatusCode::BAD_REQUEST.into_response(),
        };
    }
    let mut azure = fake.azure.lock();
    let (vm, verb) = match key.rsplit_once('/') {
        Some((vm, verb)) if *method == Method::POST => (vm.to_string(), Some(verb)),
        _ => (key.clone(), None),
    };
    let Some(state) = azure.get(&vm).cloned() else {
        return not_found_json();
    };
    if *method == Method::PATCH {
        let size = body
            .pointer("/properties/hardwareProfile/vmSize")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        fake.azure_sizes.lock().insert(vm, size.clone());
        return json_response(
            StatusCode::OK,
            json!({"properties": {"hardwareProfile": {"vmSize": size}}}),
        );
    }
    match verb {
        None => {
            let size = fake
                .azure_sizes
                .lock()
                .get(&vm)
                .cloned()
                .unwrap_or_else(|| "Standard_B2s".to_string());
            let provisioning = if *fake.no_room.lock() {
                json!({"code": "ProvisioningState/failed/AllocationFailed",
                       "message": "Allocation failed. We do not have sufficient capacity for the requested VM size in this region."})
            } else {
                json!({"code": "ProvisioningState/succeeded"})
            };
            json_response(
                StatusCode::OK,
                json!({"properties": {
                    "hardwareProfile": {"vmSize": size},
                    "instanceView": {"statuses": [
                        provisioning,
                        {"code": format!("PowerState/{state}")}
                    ]}
                }}),
            )
        }
        Some("deallocate") => {
            azure.insert(vm, "deallocated".to_string());
            StatusCode::ACCEPTED.into_response()
        }
        Some("start") => {
            if !*fake.no_room.lock() {
                azure.insert(vm, "running".to_string());
            }
            StatusCode::ACCEPTED.into_response()
        }
        Some(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

fn google_error(status: StatusCode, reason: &str, message: &str) -> Response {
    json_response(
        status,
        json!({"error": {"code": status.as_u16(), "message": message, "errors": [{"reason": reason, "message": message}]}}),
    )
}

fn operation() -> Response {
    json_response(
        StatusCode::OK,
        json!({"kind": "compute#operation", "status": "RUNNING"}),
    )
}

/// Compute Engine: instances by their status and machine type; disks, snapshots, addresses
/// and images as kept.
fn gcp(fake: &FakeCloud, method: &Method, path: &str, body: &Value) -> Response {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if let Some(disk) = path.strip_suffix("/createSnapshot") {
        let mut compute = fake.compute.lock();
        if !compute.contains_key(disk) {
            return google_error(StatusCode::NOT_FOUND, "notFound", "The disk was not found");
        }
        let snapshot = format!("projects/{GCP_PROJECT}/global/snapshots/{name}");
        if compute.contains_key(&snapshot) {
            return google_error(
                StatusCode::CONFLICT,
                "alreadyExists",
                &format!("The resource '{snapshot}' already exists"),
            );
        }
        compute.insert(
            snapshot,
            json!({"name": name, "status": "CREATING", "labels": body.get("labels")}),
        );
        return operation();
    }
    if *method == Method::POST && path.ends_with("/disks") {
        let mut compute = fake.compute.lock();
        let disk = format!("{path}/{name}");
        if compute.contains_key(&disk) {
            return google_error(
                StatusCode::CONFLICT,
                "alreadyExists",
                &format!("The resource '{disk}' already exists"),
            );
        }
        let mut made = body.clone();
        if let Some(made) = made.as_object_mut() {
            made.insert("status".into(), json!("READY"));
        }
        compute.insert(disk, made);
        return operation();
    }
    if let Some(instance) = path.strip_suffix("/setMachineType") {
        if fake.gcp.lock().get(instance).map(String::as_str) != Some("TERMINATED") {
            return google_error(
                StatusCode::BAD_REQUEST,
                "resourceNotReady",
                "The instance must be stopped to set its machine type.",
            );
        }
        let to = body
            .get("machineType")
            .and_then(Value::as_str)
            .and_then(|machine_type| machine_type.rsplit('/').next())
            .unwrap_or_default()
            .to_string();
        fake.gcp_types.lock().insert(instance.to_string(), to);
        return operation();
    }
    let kept = ["/disks/", "/snapshots/", "/addresses/", "/images/"]
        .iter()
        .any(|kind| path.contains(kind));
    if kept {
        let mut compute = fake.compute.lock();
        return match *method {
            Method::GET => match compute.get(path) {
                Some(resource) => json_response(StatusCode::OK, resource.clone()),
                None => google_error(
                    StatusCode::NOT_FOUND,
                    "notFound",
                    "The resource was not found",
                ),
            },
            Method::DELETE => match compute.remove(path) {
                Some(_) => operation(),
                None => google_error(
                    StatusCode::NOT_FOUND,
                    "notFound",
                    "The resource was not found",
                ),
            },
            _ => StatusCode::BAD_REQUEST.into_response(),
        };
    }
    let mut gcp = fake.gcp.lock();
    let (instance, verb) = match path.rsplit_once('/') {
        Some((instance, verb)) if *method == Method::POST => (instance.to_string(), Some(verb)),
        _ => (path.to_string(), None),
    };
    let Some(status) = gcp.get(&instance).cloned() else {
        return json_response(
            StatusCode::NOT_FOUND,
            json!({"error": {"code": 404, "message": "not found"}}),
        );
    };
    match verb {
        None => {
            let machine_type = fake
                .gcp_types
                .lock()
                .get(&instance)
                .cloned()
                .unwrap_or_else(|| "e2-medium".to_string());
            json_response(
                StatusCode::OK,
                json!({
                    "status": status,
                    "machineType": format!("https://www.googleapis.com/compute/v1/projects/{GCP_PROJECT}/zones/us-central1-a/machineTypes/{machine_type}"),
                }),
            )
        }
        Some("stop") => {
            gcp.insert(instance, "TERMINATED".to_string());
            operation()
        }
        Some("start") => {
            if !*fake.no_room.lock() {
                gcp.insert(instance, "RUNNING".to_string());
            }
            operation()
        }
        Some(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn start_fake_cloud() -> Result<(Arc<FakeCloud>, String), AnyError> {
    let fake = Arc::new(FakeCloud::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((fake, format!("http://{address}")))
}

// ---------------------------------------------------------------------------------------
// Mail that is kept, not sent
// ---------------------------------------------------------------------------------------

/// The emails sent, and whether the mail server takes none now.
#[derive(Debug, Default)]
pub(super) struct Outbox(pub(super) Mutex<Vec<EmailMessage>>, Mutex<bool>);

#[derive(Debug)]
struct Keeping(Arc<Outbox>);

#[async_trait]
impl MailTransport for Keeping {
    fn provider_name(&self) -> &'static str {
        "Keeping"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if *self.0 .1.lock() {
            return Err(EmailError::Validation(
                "The mail server takes no mail now.".to_string(),
            ));
        }
        self.0 .0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Keeping {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Keeping(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Keeping(Arc::clone(&self.0)))
    }
}

// ---------------------------------------------------------------------------------------
// The world
// ---------------------------------------------------------------------------------------

struct World {
    pool: PgPool,
    engine: Engine,
    fake: Arc<FakeCloud>,
    outbox: Arc<Outbox>,
    project_id: Uuid,
    owner_id: Uuid,
}

fn service_of(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

/// A mail service whose emails land in the outbox.
pub(super) async fn mail_kept(pool: &PgPool) -> Result<(Arc<Outbox>, MailService), AnyError> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
               "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
           VALUES ($1, NOW(), NOW(), 1, 'Custom SMTP', 'smtp.example.com', 587,
                   'alerts@example.com', 'OneUptime')
           ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    let outbox = Arc::new(Outbox::default());
    let mail = MailService::new(
        Arc::new(PgEmailStore::new(service_of(pool))),
        Arc::new(Keeping(Arc::clone(&outbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_string(),
    );
    Ok((outbox, mail))
}

async fn world(pool: PgPool) -> Result<World, AnyError> {
    let (fake, base) = start_fake_cloud().await?;
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    *fake.trusted_external_id.lock() = Some(external_id_for_project(&project_id.to_string()));
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Savings', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("savings-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, 'owner@example.com', $2, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(owner_id)
    .bind(format!("usr-{}", owner_id.simple()))
    .execute(&pool)
    .await?;
    let (outbox, mail) = mail_kept(&pool).await?;
    let clouds = Clouds::local(
        &base,
        AwsKeys {
            access_key_id: "AKIASERVER".to_string(),
            secret_access_key: "server-secret".to_string(),
            session_token: None,
        },
    )?;
    let engine = Engine::new(
        pool.clone(),
        clouds,
        SECRET.to_string(),
        None,
        Some(Arc::new(mail)),
    );
    Ok(World {
        pool,
        engine,
        fake,
        outbox,
        project_id,
        owner_id,
    })
}

impl World {
    async fn account(
        &self,
        provider: &str,
        account_id: &str,
        environment: &str,
        connection_id: Option<Uuid>,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "name", "provider", "accountId", "cloudConnectionId", "environment")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $3, $5, $6)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(account_id)
        .bind(provider)
        .bind(connection_id)
        .bind(environment)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn connection(
        &self,
        provider: &str,
        config: Value,
        secrets: Value,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "name", "provider", "config", "secrets", "isEnabled")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $3, $4, $5, TRUE)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(provider)
        .bind(config)
        .bind(ou_crypto::encrypt(&secrets.to_string(), SECRET))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn resource(
        &self,
        name: &str,
        provider: &str,
        resource_type: &str,
        account_id: &str,
        region: &str,
        provider_resource_id: &str,
        tags: Value,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "name", "slug", "resourceIdentifier", "cloudProvider",
                   "cloudResourceType", "cloudAccountId", "cloudRegion", "providerResourceId",
                   "cloudTags")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $4, $5, $6, $7, $8, $9, $10)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(name)
        .bind(format!("{name}-{}", id.simple()))
        .bind(provider)
        .bind(resource_type)
        .bind(account_id)
        .bind(region)
        .bind(provider_resource_id)
        .bind(tags)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn label(&self, resource_id: Uuid, name: &str) -> Result<(), AnyError> {
        let label_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "createdAt", "updatedAt", "version", "projectId",
                   "name", "slug", "color")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, '#000000')"#,
        )
        .bind(label_id)
        .bind(self.project_id)
        .bind(name)
        .bind(format!("label-{}", label_id.simple()))
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResourceLabel" ("cloudResourceId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(resource_id)
        .bind(label_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A schedule that has not run yet, or whose last run, on Wednesday at 19:00, kept this.
    async fn schedule(
        &self,
        enabled: bool,
        last_run_summary: Option<Value>,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudOffHoursSchedule" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "name", "isEnabled", "tagKey", "tagValue", "timezone",
                   "workingDays", "startTime", "stopTime", "lastRunAt", "lastRunSummary")
               VALUES ($1, NOW(), NOW(), 1, $2, 'Office hours', $3, 'Schedule', 'office-hours',
                       'UTC', '[1,2,3,4,5]'::jsonb, '08:00', '19:00', $4, $5)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(enabled)
        .bind(
            last_run_summary
                .as_ref()
                .map(|_| at("2026-12-16T19:00:00Z")),
        )
        .bind(last_run_summary)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A stop a schedule made that still stands, as the release before left it.
    #[allow(clippy::too_many_arguments)]
    async fn standing_stop(
        &self,
        schedule_id: Option<Uuid>,
        account: Uuid,
        connection: Uuid,
        resource: Uuid,
        provider: &str,
        resource_id: &str,
        target: Value,
        applied_at: &str,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudSavingsAction" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "cloudAccountId", "cloudConnectionId", "cloudResourceId",
                   "cloudOffHoursScheduleId", "provider", "kind", "status", "origin",
                   "environment", "resourceId", "resourceName", "undo", "monthlySavings",
                   "currency", "target", "progress", "undoProgress", "appliedAt")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, 'StopInstance', 'Applied',
                       'Schedule', 'NonProduction', $8,
                       (SELECT "name" FROM "CloudResource" WHERE "_id" = $5),
                       'Undoable', 0, 'USD', $9, '{"step":"done"}'::jsonb, '{}'::jsonb, $10)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(account)
        .bind(connection)
        .bind(resource)
        .bind(schedule_id)
        .bind(provider)
        .bind(resource_id)
        .bind(target)
        .bind(at(applied_at))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn action_state(&self, id: Uuid) -> Result<(String, Option<String>), AnyError> {
        Ok(sqlx::query_as(
            r#"SELECT "status", "failureMessage" FROM "CloudSavingsAction" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn summary_of(&self, schedule_id: Uuid) -> Result<Value, AnyError> {
        let summary: Option<Value> = sqlx::query_scalar(
            r#"SELECT "lastRunSummary" FROM "CloudOffHoursSchedule" WHERE "_id" = $1"#,
        )
        .bind(schedule_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(summary.unwrap_or(Value::Null))
    }

    async fn feed_types(&self, resource_id: Uuid) -> Result<Vec<String>, AnyError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "cloudResourceFeedEventType" FROM "CloudResourceFeed"
               WHERE "cloudResourceId" = $1 ORDER BY "createdAt", "_id""#,
        )
        .bind(resource_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// A change a person asked for and the owner approved, as the approval leaves it: to be
    /// made by the step job from `now`.
    async fn approved(&self, change: &Change<'_>, now: &str) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudSavingsAction" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "cloudAccountId", "cloudConnectionId", "cloudResourceId",
                   "provider", "kind", "status", "origin", "environment", "resourceId",
                   "resourceName", "toConfiguration", "finalSnapshot", "undo",
                   "monthlySavings", "currency", "target", "progress", "undoProgress",
                   "nextStepAt", "requestedByUserId", "approvedByUserId", "approvedAt")
               VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $7, $8, 'Applying', 'Person',
                       'NonProduction', $9, (SELECT "name" FROM "CloudResource" WHERE "_id" = $6),
                       $10, $11, $12, 25, 'USD', $13, '{}'::jsonb, '{}'::jsonb, $2, $14, $14,
                       $2)"#,
        )
        .bind(id)
        .bind(at(now))
        .bind(self.project_id)
        .bind(change.account)
        .bind(change.connection)
        .bind(change.resource)
        .bind(change.provider)
        .bind(change.kind)
        .bind(change.resource_id)
        .bind(change.to)
        .bind(change.final_snapshot)
        .bind(change.undo)
        .bind(&change.target)
        .bind(self.owner_id)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The owner presses Undo: the change claimed as the route claims it, to be taken back
    /// by the step job from `now`.
    async fn undo_asked(&self, id: Uuid, now: &str) -> TestResult {
        sqlx::query(
            r#"UPDATE "CloudSavingsAction"
               SET "status" = 'Undoing', "undoneByUserId" = $2,
                   "undoProgress" = jsonb_build_object('from', "status"), "nextStepAt" = $3
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(self.owner_id)
        .bind(at(now))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// What the Dashboard reads of a change.
    async fn change_row(&self, id: Uuid) -> Result<Value, AnyError> {
        Ok(sqlx::query_scalar(
            r#"SELECT jsonb_build_object('status', "status", 'summary', "summary",
                   'failureMessage', "failureMessage", 'progress', "progress",
                   'undoProgress', "undoProgress", 'measurement', "measurement")
               FROM "CloudSavingsAction" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Lets the connection's role make every change, resizes too.
    async fn grant_resizes(&self, connection: Uuid) -> TestResult {
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "config" = "config" || '{"savingsActions":"resize"}'::jsonb
               WHERE "_id" = $1"#,
        )
        .bind(connection)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// A change to make, as a saving's plan has it.
struct Change<'a> {
    account: Uuid,
    connection: Uuid,
    resource: Uuid,
    provider: &'a str,
    kind: &'a str,
    resource_id: &'a str,
    to: Option<&'a str>,
    final_snapshot: bool,
    undo: &'a str,
    target: Value,
}

/// A request's form fields, as AWS was asked.
fn fields(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// A service account key's JSON, with a key of its own.
fn service_account_json() -> Result<String, AnyError> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'static> = key.as_der()?;
    let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        body.as_bytes()
            .chunks(64)
            .map(|c| String::from_utf8_lossy(c).to_string())
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(json!({
        "type": "service_account",
        "project_id": GCP_PROJECT,
        "client_email": "savings@office-dev-1.iam.gserviceaccount.com",
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

async fn aws_world(pool: PgPool) -> Result<(World, Uuid, Uuid), AnyError> {
    let world = world(pool).await?;
    let connection = world
        .connection(
            "aws",
            json!({
                "authMethod": "aws-role",
                "roleArn": format!("arn:aws:iam::{AWS_ACCOUNT}:role/OneUptimeReadOnly"),
                "savingsActions": "clean-up",
            }),
            json!({}),
        )
        .await?;
    let account = world
        .account("aws", AWS_ACCOUNT, "Unknown", Some(connection))
        .await?;
    Ok((world, connection, account))
}

// ---------------------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------------------

/// Working hours end: the schedule stops each non-production instance and database its tag
/// picks, through the role, with the project's external id once the role is seen to
/// require it; production and resources only labels call non-production keep running.
/// Working hours begin: it starts again exactly what it stopped.
#[tokio::test]
async fn a_schedule_stops_non_production_at_night_and_starts_it_again_in_the_morning() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, _connection, _account) = aws_world(pool).await?;
    let dev = w
        .resource(
            "dev-api",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            "i-0aaaaaaaaaaaaaaa1",
            json!({"Schedule": "office-hours", "env": "dev"}),
        )
        .await?;
    let prod = w
        .resource(
            "prod-api",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            "i-0aaaaaaaaaaaaaaa2",
            json!({"Schedule": "office-hours", "env": "prod"}),
        )
        .await?;
    let labelled = w
        .resource(
            "labelled",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            "i-0aaaaaaaaaaaaaaa3",
            json!({" schedule ": " office-hours "}),
        )
        .await?;
    w.label(labelled, "Staging").await?;
    let database = w
        .resource(
            "orders-dev",
            "aws",
            "AWS::RDS::DBInstance",
            AWS_ACCOUNT,
            "us-east-1",
            &format!("arn:aws:rds:us-east-1:{AWS_ACCOUNT}:db:orders-dev"),
            json!({"Schedule": "office-hours", "Environment": "staging"}),
        )
        .await?;
    w.resource(
        "other",
        "aws",
        "AWS::EC2::Instance",
        AWS_ACCOUNT,
        "us-east-1",
        "i-0aaaaaaaaaaaaaaa4",
        json!({"Schedule": "always-on", "env": "dev"}),
    )
    .await?;
    for id in [
        "i-0aaaaaaaaaaaaaaa1",
        "i-0aaaaaaaaaaaaaaa2",
        "i-0aaaaaaaaaaaaaaa3",
        "i-0aaaaaaaaaaaaaaa4",
    ] {
        w.fake
            .ec2
            .lock()
            .insert(id.to_string(), "running".to_string());
    }
    w.fake
        .rds
        .lock()
        .insert("orders-dev".to_string(), "available".to_string());
    let schedule = w.schedule(true, None).await?;

    // Wednesday 20:00 UTC: after working hours, the schedule's first run.
    let evening = at("2026-12-16T20:00:00Z");
    w.engine.run_all_schedules(evening, None).await?;

    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0aaaaaaaaaaaaaaa1")
            .map(String::as_str),
        Some("stopped")
    );
    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0aaaaaaaaaaaaaaa2")
            .map(String::as_str),
        Some("running")
    );
    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0aaaaaaaaaaaaaaa3")
            .map(String::as_str),
        Some("running")
    );
    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0aaaaaaaaaaaaaaa4")
            .map(String::as_str),
        Some("running")
    );
    assert_eq!(
        w.fake.rds.lock().get("orders-dev").map(String::as_str),
        Some("stopped")
    );
    let actions = w.fake.aws_actions();
    // The role is checked once (with an id no project has), then signed in to once.
    assert_eq!(
        actions.iter().filter(|a| *a == "sts:AssumeRole").count(),
        2,
        "{actions:?}"
    );
    let sign_ins: Vec<Seen> = w
        .fake
        .seen()
        .into_iter()
        .filter(|s| s.path.starts_with("/aws/sts/"))
        .collect();
    assert_eq!(
        sign_ins
            .first()
            .and_then(|s| s.fields.get("DurationSeconds"))
            .map(String::as_str),
        Some("900")
    );
    assert_ne!(
        sign_ins
            .first()
            .and_then(|s| s.fields.get("ExternalId"))
            .cloned(),
        Some(external_id_for_project(&w.project_id.to_string()))
    );
    assert_eq!(
        sign_ins
            .get(1)
            .and_then(|s| s.fields.get("ExternalId"))
            .cloned(),
        Some(external_id_for_project(&w.project_id.to_string()))
    );
    assert!(actions.contains(&"ec2:StopInstances".to_string()));
    assert!(actions.contains(&"rds:StopDBInstance".to_string()));
    assert!(!w
        .fake
        .seen()
        .iter()
        .any(|s| s.fields.get("InstanceId.1").map(String::as_str) == Some("i-0aaaaaaaaaaaaaaa2")));

    let stops: Vec<(Uuid, String, String, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "cloudResourceId", "status", "kind", "appliedAt" FROM "CloudSavingsAction"
           WHERE "cloudOffHoursScheduleId" = $1 ORDER BY "kind""#,
    )
    .bind(schedule)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(stops.len(), 2, "{stops:?}");
    assert!(stops
        .iter()
        .all(|(_, status, _, applied)| status == "Applied" && *applied == Some(evening)));
    assert_eq!(
        stops.iter().map(|(r, ..)| *r).collect::<Vec<_>>(),
        vec![database, dev]
    );
    assert_eq!(w.feed_types(dev).await?, vec!["SavingsActionApplied"]);
    assert!(w.feed_types(prod).await?.is_empty());
    let summary = w.summary_of(schedule).await?;
    assert_eq!(summary["runningNow"], json!(false));
    assert_eq!(summary["matched"], json!(4));
    assert_eq!(summary["stopped"], json!(2));
    assert_eq!(summary["skippedProduction"], json!(1));
    assert_eq!(summary["skippedNotKnown"], json!(1));
    assert_eq!(summary["skippedNoAccess"], json!(0));
    assert_eq!(summary["nextChangeAt"], json!("2026-12-17T08:00:00.000Z"));

    // Five minutes later nothing turned: nothing is asked of the cloud.
    let asked = w.fake.seen().len();
    w.engine
        .run_all_schedules(at("2026-12-16T20:05:00Z"), None)
        .await?;
    assert_eq!(w.fake.seen().len(), asked);

    // Thursday 08:01 UTC: working hours began: both are started again.
    let morning = at("2026-12-17T08:01:00Z");
    w.engine.run_all_schedules(morning, None).await?;
    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0aaaaaaaaaaaaaaa1")
            .map(String::as_str),
        Some("running")
    );
    assert_eq!(
        w.fake.rds.lock().get("orders-dev").map(String::as_str),
        Some("available")
    );
    let ended: Vec<(String, Option<f64>)> = sqlx::query_as(
        r#"SELECT "status", "savedHours"::float8 FROM "CloudSavingsAction"
           WHERE "cloudOffHoursScheduleId" = $1"#,
    )
    .bind(schedule)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        ended,
        vec![
            ("Ended".to_string(), Some(12.02)),
            ("Ended".to_string(), Some(12.02))
        ]
    );
    let summary = w.summary_of(schedule).await?;
    assert_eq!(summary["runningNow"], json!(true));
    assert_eq!(summary["started"], json!(2));
    assert_eq!(summary["failed"], json!(0));
    assert_eq!(summary["hoursThisMonth"], json!(24.0));
    assert_eq!(summary["nextChangeAt"], json!("2026-12-17T19:00:00.000Z"));
    Ok(())
}

/// The release before wrote `{"status":"evaluated"}` over every schedule's last run, so no
/// run knows whether its hours turned; in working hours what it stopped is started again.
/// A stop whose schedule was deleted is started at once; one whose schedule was switched
/// off, in that schedule's working hours.
#[tokio::test]
async fn stops_the_release_before_left_standing_are_started_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    // Azure, for the schedule whose last run the release before overwrote.
    let azure_connection = w
        .connection(
            "azure",
            json!({
                "tenantId": "contoso.onmicrosoft.com",
                "clientId": "11111111-2222-3333-4444-555555555555",
                "savingsActions": "clean-up",
            }),
            json!({"clientSecret": "app-secret"}),
        )
        .await?;
    let azure_account = w
        .account(
            "azure",
            SUBSCRIPTION,
            "NonProduction",
            Some(azure_connection),
        )
        .await?;
    let arm = format!("/subscriptions/{SUBSCRIPTION}/resourceGroups/dev-rg/providers/Microsoft.Compute/virtualMachines/web-01");
    let vm = w
        .resource(
            "web-01",
            "azure",
            "Microsoft.Compute/virtualMachines",
            SUBSCRIPTION,
            "westeurope",
            &arm,
            json!({"Schedule": "office-hours"}),
        )
        .await?;
    w.fake
        .azure
        .lock()
        .insert(arm.to_lowercase(), "deallocated".to_string());
    let overwritten = w
        .schedule(true, Some(json!({"status": "evaluated"})))
        .await?;
    let azure_target = json!({
        "provider": "azure", "type": "Instance", "id": "web-01", "location": "",
        "account": SUBSCRIPTION, "resourceGroup": "dev-rg", "armId": arm,
    });
    let azure_stop = w
        .standing_stop(
            Some(overwritten),
            azure_account,
            azure_connection,
            vm,
            "azure",
            &arm,
            azure_target,
            "2026-12-16T19:00:00Z",
        )
        .await?;

    // Google Cloud, for a deleted schedule and a switched-off one.
    let gcp_connection = w
        .connection(
            "gcp",
            json!({"projectIds": GCP_PROJECT, "savingsActions": "clean-up"}),
            json!({"serviceAccountJson": service_account_json()?}),
        )
        .await?;
    let gcp_account = w
        .account("gcp", GCP_PROJECT, "NonProduction", Some(gcp_connection))
        .await?;
    let mut gcp_stops = Vec::new();
    for name in ["batch-1", "batch-2"] {
        let full = format!(
            "//compute.googleapis.com/projects/{GCP_PROJECT}/zones/us-central1-a/instances/{name}"
        );
        let resource = w
            .resource(
                name,
                "gcp",
                "gce_instance",
                GCP_PROJECT,
                "us-central1",
                &full,
                json!({}),
            )
            .await?;
        w.fake.gcp.lock().insert(
            format!("projects/{GCP_PROJECT}/zones/us-central1-a/instances/{name}"),
            "TERMINATED".to_string(),
        );
        gcp_stops.push((name, resource));
    }
    let deleted = w.schedule(true, None).await?;
    sqlx::query(r#"UPDATE "CloudOffHoursSchedule" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted)
        .execute(&w.pool)
        .await?;
    let switched_off = w
        .schedule(false, Some(json!({"runningNow": false})))
        .await?;
    let mut stop_ids = Vec::new();
    for ((name, resource), schedule) in gcp_stops.iter().zip([deleted, switched_off]) {
        let target = json!({
            "provider": "gcp", "type": "Instance", "id": name, "location": "us-central1-a",
            "account": GCP_PROJECT, "gcpScope": "zone",
        });
        stop_ids.push(
            w.standing_stop(
                Some(schedule),
                gcp_account,
                gcp_connection,
                *resource,
                "gcp",
                &format!("//compute.googleapis.com/projects/{GCP_PROJECT}/zones/us-central1-a/instances/{name}"),
                target,
                "2026-12-16T19:00:00Z",
            )
            .await?,
        );
    }

    // Saturday 03:00: no schedule's working hours: only the deleted schedule's stop starts.
    w.engine
        .run_all_schedules(at("2026-12-19T03:00:00Z"), None)
        .await?;
    assert_eq!(w.action_state(stop_ids[0]).await?.0, "Ended");
    assert_eq!(w.action_state(stop_ids[1]).await?.0, "Applied");
    assert_eq!(w.action_state(azure_stop).await?.0, "Applied");
    assert_eq!(
        w.fake.writes(),
        vec![format!(
            "POST /gcp/projects/{GCP_PROJECT}/zones/us-central1-a/instances/batch-1/start"
        )]
    );

    // Monday 09:00: the switched-off schedule's stop, and the overwritten one's, start.
    w.engine
        .run_all_schedules(at("2026-12-21T09:00:00Z"), None)
        .await?;
    assert_eq!(w.action_state(stop_ids[1]).await?.0, "Ended");
    assert_eq!(w.action_state(azure_stop).await?.0, "Ended");
    assert_eq!(
        w.fake
            .azure
            .lock()
            .get(&arm.to_lowercase())
            .map(String::as_str),
        Some("running")
    );
    assert!(w.fake.writes().contains(&format!("POST /azure{arm}/start")));
    let summary = w.summary_of(overwritten).await?;
    assert_eq!(summary["runningNow"], json!(true));
    assert_eq!(summary["started"], json!(1));
    // The switched-off schedule's last run is its own to keep: nothing ran it.
    assert_eq!(
        w.summary_of(switched_off).await?,
        json!({"runningNow": false})
    );
    Ok(())
}

/// What a schedule stopped before it was switched off is started when its working hours begin,
/// however many others are switched off for good, with nothing to start or not in their hours yet
/// (#17629).
#[tokio::test]
async fn others_that_are_switched_off_keep_no_machine_stopped() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let instance = "i-0ddddddddddddddd1";
    let resource = w
        .resource(
            "dev-api",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            instance,
            json!({"env": "dev"}),
        )
        .await?;
    let mut mornings = ["2026-12-17T08:01:00Z", "2026-12-18T08:01:00Z"].into_iter();
    for (start_time, stop_time, first_id) in [("08:00", "19:00", 1), ("20:00", "06:00", 1_001)] {
        // Older than the one that has a machine to start, with lower ids and more of them than
        // a run used to read.
        sqlx::query(
            r#"INSERT INTO "CloudOffHoursSchedule" ("_id", "version", "projectId", "name",
                   "isEnabled", "tagKey", "tagValue", "timezone", "startTime", "stopTime")
               SELECT ('00000000-0000-0000-0000-' || LPAD(n::text, 12, '0'))::uuid, 1, $1,
                      'Left off', FALSE, 'Schedule', 'others', 'UTC', $2, $3
               FROM generate_series($4::int, $4::int + 200) n"#,
        )
        .bind(w.project_id)
        .bind(start_time)
        .bind(stop_time)
        .bind(first_id)
        .execute(&w.pool)
        .await?;
        let schedule = w.schedule(false, None).await?;
        w.fake
            .ec2
            .lock()
            .insert(instance.to_string(), "stopped".to_string());
        let target = json!({"provider": "aws", "type": "Instance", "id": instance,
                            "location": "us-east-1", "account": AWS_ACCOUNT});
        let stop = w
            .standing_stop(
                Some(schedule),
                account,
                connection,
                resource,
                "aws",
                instance,
                target,
                "2026-12-16T19:00:00Z",
            )
            .await?;
        // Each of the others with hours at night has a stop of its own that waits for them.
        sqlx::query(
            r#"INSERT INTO "CloudSavingsAction" ("version", "projectId", "cloudAccountId",
                   "cloudConnectionId", "cloudResourceId", "cloudOffHoursScheduleId", "provider",
                   "kind", "status", "origin", "environment", "resourceId", "resourceName",
                   "undo", "monthlySavings", "currency", "target", "progress", "undoProgress",
                   "appliedAt", "updatedAt")
               SELECT 1, a."projectId", a."cloudAccountId", a."cloudConnectionId",
                      a."cloudResourceId", s."_id", a."provider", a."kind", a."status",
                      a."origin", a."environment", a."resourceId", a."resourceName", a."undo",
                      a."monthlySavings", a."currency", a."target", a."progress",
                      a."undoProgress", a."appliedAt", a."updatedAt" - interval '1 hour'
               FROM "CloudSavingsAction" a, "CloudOffHoursSchedule" s
               WHERE a."_id" = $1 AND s."startTime" = '20:00'"#,
        )
        .bind(stop)
        .execute(&w.pool)
        .await?;

        let morning = at(mornings.next().ok_or("a morning")?);
        w.engine.run_all_schedules(morning, None).await?;
        assert_eq!(w.action_state(stop).await?.0, "Ended");
        assert_eq!(
            w.fake.ec2.lock().get(instance).map(String::as_str),
            Some("running")
        );
    }
    let waiting = r#"SELECT COUNT(*) FROM "CloudSavingsAction" WHERE "status" = 'Applied'"#;
    let waiting: i64 = sqlx::query_scalar(waiting).fetch_one(&w.pool).await?;
    assert_eq!(waiting, 201, "the others wait for their hours");
    Ok(())
}

const DEV_BOX: &str = "i-0fffffffffffffff1";
const LAB_BOX: &str = "i-0fffffffffffffff2";

impl World {
    /// An instance tagged `Schedule` = `tag`, that is not production and is `state`.
    async fn instance(&self, id: &str, tag: &str, state: &str) -> TestResult {
        self.resource(
            "dev-box",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            id,
            json!({"Schedule": tag, "env": "dev"}),
        )
        .await?;
        self.turn(id, state);
        Ok(())
    }

    /// Somebody starts or stops an instance by hand.
    fn turn(&self, id: &str, state: &str) {
        let mut instances = self.fake.ec2.lock();
        instances.insert(id.to_string(), state.to_string());
    }

    fn state_of(&self, id: &str) -> Option<String> {
        self.fake.ec2.lock().get(id).cloned()
    }

    /// The instances EC2 was asked to stop, in order.
    fn stops_asked(&self) -> Vec<String> {
        let asked = self.fake.aws_asked("StopInstances").into_iter();
        asked
            .filter_map(|mut fields| fields.remove("InstanceId.1"))
            .collect()
    }

    /// Changes a schedule through its hooks, as every way of changing one does.
    async fn change_schedule(&self, id: Uuid, change: Value) -> TestResult {
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &ModelHookDeps::default())?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let schedules = find_table("CloudOffHoursSchedule").ok_or("the schedules")?;
        let change = change.as_object().cloned().unwrap_or_default();
        service
            .update_one_by_id(schedules, id, change, None, &InteractionProps::root())
            .await?;
        Ok(())
    }

    /// Has `change` made to the schedules as each stop begins, as if somebody made it just then.
    async fn on_each_stop(&self, change: &str) -> TestResult {
        for sql in [
            format!(
                r#"CREATE OR REPLACE FUNCTION change_schedules() RETURNS trigger LANGUAGE plpgsql
                   AS $$ BEGIN {change}; RETURN NULL; END $$"#
            ),
            r#"CREATE OR REPLACE TRIGGER change_schedules AFTER INSERT ON "CloudSavingsAction"
               FOR EACH ROW EXECUTE FUNCTION change_schedules()"#
                .to_string(),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    async fn run_schedules(&self, time: &str) -> TestResult {
        self.engine.run_all_schedules(at(time), None).await?;
        Ok(())
    }

    async fn last_run_at(&self, schedule: Uuid) -> Result<Option<DateTime<Utc>>, AnyError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "lastRunAt" FROM "CloudOffHoursSchedule" WHERE "_id" = $1"#,
        )
        .bind(schedule)
        .fetch_one(&self.pool)
        .await?)
    }
}

/// A schedule that is switched on again outside its working hours does what a new one does: its
/// next run stops what its tag picks, and its row shows that run. So does one whose tag is
/// changed there (#20601).
#[tokio::test]
async fn a_schedule_switched_on_again_in_the_evening_stops_what_it_picks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, _connection, _account) = aws_world(pool).await?;
    w.instance(DEV_BOX, "office-hours", "running").await?;
    w.instance(LAB_BOX, "lab", "running").await?;
    let schedule = w.schedule(true, None).await?;
    w.run_schedules("2026-12-15T20:00:00Z").await?;
    assert_eq!(w.stops_asked(), [DEV_BOX]);

    // Switched off that night, it starts the instance in the morning and stops it no more.
    w.change_schedule(schedule, json!({"isEnabled": false}))
        .await?;
    w.run_schedules("2026-12-16T08:00:00Z").await?;
    w.run_schedules("2026-12-16T20:00:00Z").await?;
    assert_eq!(w.state_of(DEV_BOX).as_deref(), Some("running"));

    // Friday evening.
    w.change_schedule(schedule, json!({"isEnabled": true}))
        .await?;
    assert_eq!(w.last_run_at(schedule).await?, None);
    w.run_schedules("2026-12-18T20:00:00Z").await?;
    assert_eq!(w.stops_asked(), [DEV_BOX, DEV_BOX]);
    let summary = w.summary_of(schedule).await?;
    assert_eq!(summary["runningNow"], json!(false));
    assert_eq!(summary["matched"], json!(1));
    assert_eq!(summary["stopped"], json!(1));
    assert_eq!(summary["nextChangeAt"], json!("2026-12-21T08:00:00.000Z"));
    assert_eq!(
        w.last_run_at(schedule).await?,
        Some(at("2026-12-18T20:00:00Z"))
    );

    // With another tag from Saturday on, it stops what that picks, and starts all on Monday.
    w.change_schedule(schedule, json!({"tagValue": "lab"}))
        .await?;
    w.run_schedules("2026-12-19T10:00:00Z").await?;
    assert_eq!(w.stops_asked(), [DEV_BOX, DEV_BOX, LAB_BOX]);
    w.run_schedules("2026-12-21T08:00:00Z").await?;
    for id in [DEV_BOX, LAB_BOX] {
        assert_eq!(w.state_of(id).as_deref(), Some("running"), "{id}");
    }
    Ok(())
}

/// While a schedule is on, what somebody starts by hand outside working hours runs. Switched off
/// for a few minutes, it stops what it picks as a new one does, but nothing a second time
/// (#20601).
#[tokio::test]
async fn a_schedule_switched_off_for_a_few_minutes_stops_nothing_twice() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, _connection, _account) = aws_world(pool).await?;
    w.instance(DEV_BOX, "office-hours", "running").await?;
    w.instance(LAB_BOX, "office-hours", "stopped").await?;
    let schedule = w.schedule(true, None).await?;
    w.run_schedules("2026-12-18T19:00:00Z").await?;
    assert_eq!(w.stops_asked(), [DEV_BOX]);

    // On Saturday somebody starts both.
    w.turn(DEV_BOX, "running");
    w.turn(LAB_BOX, "running");
    w.run_schedules("2026-12-19T10:00:00Z").await?;
    assert_eq!(w.stops_asked(), [DEV_BOX]);

    w.change_schedule(schedule, json!({"isEnabled": false}))
        .await?;
    w.change_schedule(schedule, json!({"isEnabled": true}))
        .await?;
    w.run_schedules("2026-12-19T10:05:00Z").await?;
    w.run_schedules("2026-12-19T10:10:00Z").await?;
    assert_eq!(w.stops_asked(), [DEV_BOX, LAB_BOX]);
    assert_eq!(w.state_of(DEV_BOX).as_deref(), Some("running"));
    assert_eq!(w.starts_asked(), 0);
    assert_eq!(w.summary_of(schedule).await?["matched"], json!(2));
    Ok(())
}

/// Working hours that began and ended with no run between them, as when the server was down for
/// a day, have ended all the same (#20601).
#[tokio::test]
async fn working_hours_that_no_run_saw_end_too() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, _connection, _account) = aws_world(pool).await?;
    w.instance(DEV_BOX, "office-hours", "running").await?;
    w.schedule(true, Some(json!({"runningNow": false}))).await?;
    w.run_schedules("2026-12-17T07:55:00Z").await?;
    assert!(w.stops_asked().is_empty());
    w.run_schedules("2026-12-17T19:05:00Z").await?;
    assert_eq!(w.stops_asked(), [DEV_BOX]);
    Ok(())
}

/// A run that read its schedule before it was switched on again is not the first run since
/// (#20601).
#[tokio::test]
async fn a_schedule_switched_on_while_it_is_run_is_run_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, _connection, _account) = aws_world(pool).await?;
    w.instance(DEV_BOX, "office-hours", "running").await?;
    let schedule = w.schedule(true, Some(json!({"runningNow": false}))).await?;
    let read_before = load_schedule(&w.pool, schedule, w.project_id)
        .await?
        .ok_or("the schedule")?;
    w.change_schedule(schedule, json!({"isEnabled": false}))
        .await?;
    w.change_schedule(schedule, json!({"isEnabled": true}))
        .await?;
    w.engine
        .run_schedule(&read_before, at("2026-12-16T19:05:00Z"), None)
        .await?;
    assert!(w.stops_asked().is_empty());
    assert_eq!(w.last_run_at(schedule).await?, None);
    w.run_schedules("2026-12-16T19:10:00Z").await?;
    assert_eq!(w.stops_asked(), [DEV_BOX]);
    Ok(())
}

/// A schedule that is switched off or deleted while it stops its machines, or before its turn in
/// that run came, stops no further one. What it stopped is started again: in its working hours,
/// or at once when it was deleted (#20685).
#[tokio::test]
async fn a_schedule_switched_off_while_it_is_run_stops_no_more() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, _connection, _account) = aws_world(pool).await?;
    let boxes = [DEV_BOX, LAB_BOX];
    for id in boxes {
        w.instance(id, "office-hours", "running").await?;
        w.schedule(true, None).await?;
    }
    let running = || {
        boxes
            .map(|id| w.state_of(id))
            .iter()
            .flatten()
            .filter(|state| *state == "running")
            .count()
    };
    w.on_each_stop(
        r#"UPDATE "CloudOffHoursSchedule" SET "isEnabled" = FALSE, "version" = "version" + 1"#,
    )
    .await?;
    w.run_schedules("2026-12-16T20:00:00Z").await?;
    assert_eq!(running(), 1);
    w.run_schedules("2026-12-17T08:00:00Z").await?;
    assert_eq!(running(), 2);

    w.on_each_stop(r#"DELETE FROM "CloudOffHoursSchedule""#)
        .await?;
    sqlx::query(r#"UPDATE "CloudOffHoursSchedule" SET "isEnabled" = TRUE"#)
        .execute(&w.pool)
        .await?;
    w.run_schedules("2026-12-17T20:00:00Z").await?;
    assert_eq!(w.stops_asked().len(), 2);
    assert_eq!(running(), 2);
    Ok(())
}

/// The stops of the months before hide none of this month's (#17561).
#[tokio::test]
async fn a_schedule_counts_its_hours_of_this_month_after_thousands_of_stops() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, _connection, account) = aws_world(pool).await?;
    let schedule = w.schedule(true, None).await?;
    let stop = async |count: i32, applied_at: &str, ended_at: Option<&str>| {
        sqlx::query(
            r#"INSERT INTO "CloudSavingsAction" ("version", "projectId", "cloudAccountId",
                   "cloudOffHoursScheduleId", "provider", "kind", "status", "origin",
                   "environment", "resourceId", "undo", "monthlySavings", "currency", "appliedAt",
                   "endedAt")
               SELECT 1, $1, $2, $3, 'aws', 'StopInstance',
                      CASE WHEN $6::timestamptz IS NULL THEN 'Applied' ELSE 'Ended' END,
                      'Schedule', 'NonProduction', 'i-' || n, 'Undoable', 0, 'USD', $5, $6
               FROM generate_series(1, $4) AS n"#,
        )
        .bind(w.project_id)
        .bind(account)
        .bind(schedule)
        .bind(count)
        .bind(at(applied_at))
        .bind(ended_at.map(at))
        .execute(&w.pool)
        .await
    };
    stop(5_000, "2026-11-10T19:00:00Z", Some("2026-11-11T08:00:00Z")).await?;
    // The night into this month: eight hours of it. And one that stands since fifteen hours.
    stop(1, "2026-11-30T19:00:00Z", Some("2026-12-01T08:00:00Z")).await?;
    stop(1, "2026-12-17T19:00:00Z", None).await?;
    let hours = w
        .engine
        .hours_this_month(schedule, at("2026-12-18T10:00:00Z"))
        .await?;
    assert_eq!(hours, 23.0);
    Ok(())
}

/// A stop that cannot be started again stays stopped, says why, and its owners are emailed:
/// once a day, however often the schedule tries.
#[tokio::test]
async fn a_stop_that_cannot_be_started_again_is_told_to_its_owners() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let resource = w
        .resource(
            "dev-worker",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            "i-0bbbbbbbbbbbbbbb1",
            json!({"Schedule": "office-hours", "env": "dev"}),
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "CloudResourceOwnerUser" ("_id", "createdAt", "updatedAt", "version",
               "projectId", "userId", "cloudResourceId")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project_id)
    .bind(w.owner_id)
    .bind(resource)
    .execute(&w.pool)
    .await?;
    w.fake
        .ec2
        .lock()
        .insert("i-0bbbbbbbbbbbbbbb1".to_string(), "stopped".to_string());
    // The schedule was deleted, and savings actions were turned off on the connection.
    let stop = w
        .standing_stop(
            None,
            account,
            connection,
            resource,
            "aws",
            "i-0bbbbbbbbbbbbbbb1",
            json!({"provider": "aws", "type": "Instance", "id": "i-0bbbbbbbbbbbbbbb1",
                   "location": "us-east-1", "account": AWS_ACCOUNT}),
            "2026-12-16T19:00:00Z",
        )
        .await?;
    sqlx::query(
        r#"UPDATE "CloudConnection" SET "config" = "config" || '{"savingsActions":"off"}'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(connection)
    .execute(&w.pool)
    .await?;

    w.engine
        .run_all_schedules(at("2026-12-17T08:00:00Z"), None)
        .await?;
    let (status, failure) = w.action_state(stop).await?;
    assert_eq!(status, "Applied");
    assert_eq!(
        failure.as_deref(),
        Some("Undo failed: Savings actions are off on the account's cloud connection, so nothing was changed. Turn them on and run its setup command again.")
    );
    assert!(w.fake.aws_actions().is_empty(), "nothing was asked of AWS");
    assert_eq!(w.feed_types(resource).await?, vec!["SavingsActionFailed"]);
    let sent = w.outbox.0.lock().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, "owner@example.com");
    assert_eq!(sent[0].subject, "dev-worker was not started again");
    assert!(sent[0].html.contains("Savings actions are off"));
    assert!(!sent[0].html.contains("Undo failed"));
    assert!(sent[0]
        .html
        .contains("Its schedule was deleted: OneUptime tries again every five minutes."));
    let deliveries: Vec<(String, Uuid, bool)> = sqlx::query_as(
        r#"SELECT "status", "userId", "isProjectOwner" FROM "OwnerNotificationDelivery"
           WHERE "kind" = 'CloudSavingsStartFailed' AND "eventId" = $1"#,
    )
    .bind(stop)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(deliveries, vec![("Sent".to_string(), w.owner_id, false)]);

    // Five minutes later, and the next day, it is tried again, and fails in the same way: said
    // once.
    for later in ["2026-12-17T08:05:00Z", "2026-12-18T08:00:00Z"] {
        w.engine.run_all_schedules(at(later), None).await?;
    }
    assert_eq!(w.change_row(stop).await?["undoProgress"]["failedStarts"], 3);
    assert_eq!(w.feed_types(resource).await?.len(), 1);
    assert_eq!(w.outbox.0.lock().len(), 1);
    Ok(())
}

/// An instance of `owner@example.com` that a schedule stopped the evening before: the schedule
/// runs again from 08:00 on Thursday.
struct StoppedInstance {
    schedule: Uuid,
    resource: Uuid,
    stop: Uuid,
}

const STOPPED: &str = "i-0eeeeeeeeeeeeeee1";
const NO_CAPACITY: (StatusCode, &str, &str) = (
    StatusCode::INTERNAL_SERVER_ERROR,
    "InsufficientInstanceCapacity",
    "We currently do not have sufficient t3.micro capacity in the Availability Zone you requested.",
);

impl World {
    async fn stopped_instance(
        &self,
        connection: Uuid,
        account: Uuid,
    ) -> Result<StoppedInstance, AnyError> {
        let resource = self
            .resource(
                "dev-web",
                "aws",
                "AWS::EC2::Instance",
                AWS_ACCOUNT,
                "us-east-1",
                STOPPED,
                json!({"Schedule": "office-hours", "env": "dev"}),
            )
            .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResourceOwnerUser" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "userId", "cloudResourceId")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project_id)
        .bind(self.owner_id)
        .bind(resource)
        .execute(&self.pool)
        .await?;
        self.fake
            .ec2
            .lock()
            .insert(STOPPED.to_string(), "stopped".to_string());
        let schedule = self
            .schedule(true, Some(json!({"runningNow": false})))
            .await?;
        let stop = self
            .standing_stop(
                Some(schedule),
                account,
                connection,
                resource,
                "aws",
                STOPPED,
                json!({"provider": "aws", "type": "Instance", "id": STOPPED,
                       "location": "us-east-1", "account": AWS_ACCOUNT}),
                "2026-12-16T19:00:00Z",
            )
            .await?;
        Ok(StoppedInstance {
            schedule,
            resource,
            stop,
        })
    }

    /// Runs the schedules at each of these times on Thursday, 17 December 2026.
    async fn run_on_thursday(&self, times: &[&str]) -> TestResult {
        for time in times {
            self.engine
                .run_all_schedules(at(&format!("2026-12-17T{time}:00Z")), None)
                .await?;
        }
        Ok(())
    }

    /// The emails sent: to whom, and their subject.
    fn emails(&self) -> Vec<(String, String)> {
        let sent = self.outbox.0.lock();
        sent.iter()
            .map(|email| (email.to.clone(), email.subject.clone()))
            .collect()
    }

    /// The starts asked of EC2, those sent again after a failure included.
    fn starts_asked(&self) -> usize {
        self.fake.aws_asked("StartInstances").len()
    }

    /// The emails kept about a stop: their status and how often they were tried.
    async fn deliveries(&self, stop: Uuid) -> Result<Vec<(String, i32)>, AnyError> {
        Ok(sqlx::query_as(
            r#"SELECT "status", "attempts" FROM "OwnerNotificationDelivery"
               WHERE "eventId" = $1 ORDER BY "createdAt", "kind""#,
        )
        .bind(stop)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// A start that fails is tried again every five minutes while working hours run, and what was
/// started once is left as people leave it (#18823).
#[tokio::test]
async fn a_start_that_fails_is_tried_again_while_working_hours_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let stopped = w.stopped_instance(connection, account).await?;
    *w.fake.start_refused.lock() = Some(NO_CAPACITY);

    for (time, failed) in [("08:00", 1), ("08:05", 2)] {
        w.run_on_thursday(&[time]).await?;
        let (status, failure) = w.action_state(stopped.stop).await?;
        assert_eq!(status, "Applied");
        let failure = failure.unwrap_or_default();
        assert!(
            failure.contains("sufficient t3.micro capacity"),
            "{failure}"
        );
        assert_eq!(
            w.change_row(stopped.stop).await?["undoProgress"]["failedStarts"],
            failed
        );
        let summary = w.summary_of(stopped.schedule).await?;
        assert_eq!(summary["runningNow"], json!(true));
        assert_eq!(summary["started"], json!(0));
        assert_eq!(summary["failed"], json!(1));
    }

    *w.fake.start_refused.lock() = None;
    w.run_on_thursday(&["08:10"]).await?;
    assert_eq!(
        w.action_state(stopped.stop).await?,
        ("Ended".to_string(), None)
    );
    let state = || w.fake.ec2.lock().get(STOPPED).cloned();
    assert_eq!(state().as_deref(), Some("running"));
    let summary = w.summary_of(stopped.schedule).await?;
    assert_eq!(summary["started"], json!(1));
    assert_eq!(summary["failed"], json!(0));
    // Two tries are no news for its owners, and its timeline says once that it failed.
    assert!(w.emails().is_empty());
    assert_eq!(
        w.feed_types(stopped.resource).await?,
        vec!["SavingsActionFailed"]
    );

    // Somebody stops it by hand: it stays stopped.
    let asked = w.starts_asked();
    w.fake
        .ec2
        .lock()
        .insert(STOPPED.to_string(), "stopped".to_string());
    w.run_on_thursday(&["08:15", "12:00"]).await?;
    assert_eq!(state().as_deref(), Some("stopped"));
    assert_eq!(w.starts_asked(), asked);
    assert_eq!(w.summary_of(stopped.schedule).await?["started"], json!(0));
    Ok(())
}

/// The owners hear once that a machine does not start, after some tries, and once that it runs
/// again (#18823).
#[tokio::test]
async fn owners_hear_that_a_machine_does_not_start_and_that_it_runs_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let stopped = w.stopped_instance(connection, account).await?;
    *w.fake.start_refused.lock() = Some(NO_CAPACITY);
    let failed = (
        "owner@example.com".to_string(),
        "dev-web was not started again".to_string(),
    );
    let runs = (
        "owner@example.com".to_string(),
        "dev-web runs again".to_string(),
    );

    w.run_on_thursday(&["08:00", "08:05"]).await?;
    assert!(w.emails().is_empty());
    w.run_on_thursday(&["08:10"]).await?;
    assert_eq!(w.emails(), std::slice::from_ref(&failed));
    let html = w.outbox.0.lock()[0].html.clone();
    for part in [
        "Office hours",
        "sufficient t3.micro capacity",
        "OneUptime tries again every five minutes while the schedule's working hours run.",
        "You hear from OneUptime when it runs again.",
    ] {
        assert!(html.contains(part), "{part} is not in {html}");
    }

    // It fails for the rest of the day, and on the next morning: nobody hears it twice.
    w.run_on_thursday(&["08:15", "18:55"]).await?;
    w.engine
        .run_all_schedules(at("2026-12-18T08:00:00Z"), None)
        .await?;
    assert_eq!(w.emails(), std::slice::from_ref(&failed));

    *w.fake.start_refused.lock() = None;
    for time in ["2026-12-18T08:05:00Z", "2026-12-18T08:10:00Z"] {
        w.engine.run_all_schedules(at(time), None).await?;
        assert_eq!(w.action_state(stopped.stop).await?.0, "Ended");
        assert_eq!(w.emails(), [failed.clone(), runs.clone()]);
    }
    Ok(())
}

/// The owners hear at once of a start that only a person can repair, and what kept them from
/// hearing it is tried again: owners that could not be read, and an email that could not be sent
/// (#18823).
#[tokio::test]
async fn an_email_about_a_start_that_failed_is_tried_until_it_is_sent() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let stopped = w.stopped_instance(connection, account).await?;
    *w.fake.start_refused.lock() = Some((
        StatusCode::FORBIDDEN,
        "UnauthorizedOperation",
        "You are not authorized to perform this operation.",
    ));

    // Who owns it cannot be read.
    sqlx::query(r#"ALTER TABLE "CloudResourceOwnerUser" RENAME TO "Away""#)
        .execute(&w.pool)
        .await?;
    w.run_on_thursday(&["08:00"]).await?;
    sqlx::query(r#"ALTER TABLE "Away" RENAME TO "CloudResourceOwnerUser""#)
        .execute(&w.pool)
        .await?;
    assert!(w.deliveries(stopped.stop).await?.is_empty());

    // The mail server takes no mail.
    *w.outbox.1.lock() = true;
    w.run_on_thursday(&["08:05", "08:10"]).await?;
    assert_eq!(
        w.deliveries(stopped.stop).await?,
        [("Failed".to_string(), 2)]
    );
    assert!(w.emails().is_empty());

    // It takes mail again: sent at the next attempt, ten minutes after the last one.
    *w.outbox.1.lock() = false;
    w.run_on_thursday(&["08:15"]).await?;
    assert!(w.emails().is_empty());
    w.run_on_thursday(&["08:20", "08:25"]).await?;
    assert_eq!(w.deliveries(stopped.stop).await?, [("Sent".to_string(), 3)]);
    assert_eq!(w.emails().len(), 1);

    // So is the email that it runs again.
    *w.outbox.1.lock() = true;
    *w.fake.start_refused.lock() = None;
    w.run_on_thursday(&["08:30"]).await?;
    assert_eq!(w.emails().len(), 1);
    *w.outbox.1.lock() = false;
    w.run_on_thursday(&["08:35", "08:40"]).await?;
    let emails = w.emails();
    assert_eq!(emails.len(), 2);
    assert_eq!(emails[1].1, "dev-web runs again");
    Ok(())
}

/// A machine that is not in its cloud any more is not tried again once its owners know, and they
/// do not hear that it runs (#18823).
#[tokio::test]
async fn a_machine_that_is_gone_is_told_of_and_not_tried_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let stopped = w.stopped_instance(connection, account).await?;
    w.fake.ec2.lock().clear();

    *w.outbox.1.lock() = true;
    w.run_on_thursday(&["08:00"]).await?;
    assert_eq!(w.action_state(stopped.stop).await?.0, "Applied");
    *w.outbox.1.lock() = false;
    w.run_on_thursday(&["08:05"]).await?;
    let (status, failure) = w.action_state(stopped.stop).await?;
    assert_eq!(status, "Ended");
    assert_eq!(
        failure,
        Some(format!(
            "Undo failed: Instance {STOPPED} was not found: it may have been terminated."
        ))
    );
    assert!(w.outbox.0.lock()[0]
        .html
        .contains("It is not in your cloud any more, so OneUptime does not try again."));

    let asked = w.fake.seen().len();
    w.run_on_thursday(&["08:10", "08:15"]).await?;
    assert_eq!(w.fake.seen().len(), asked);
    assert_eq!(w.emails().len(), 1);
    assert_eq!(w.summary_of(stopped.schedule).await?["failed"], json!(0));
    Ok(())
}

/// Azure and Google Cloud take a start first and look for room for the machine after that: a
/// start is done once the machine runs, and one that found no room is made again (#18823).
#[tokio::test]
async fn a_start_that_finds_no_room_is_made_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let schedule = w.schedule(true, Some(json!({"runningNow": false}))).await?;
    let azure = w
        .connection(
            "azure",
            json!({
                "tenantId": "contoso.onmicrosoft.com",
                "clientId": "11111111-2222-3333-4444-555555555555",
                "savingsActions": "clean-up",
            }),
            json!({"clientSecret": "app-secret"}),
        )
        .await?;
    let gcp = w
        .connection(
            "gcp",
            json!({"projectIds": GCP_PROJECT, "savingsActions": "clean-up"}),
            json!({"serviceAccountJson": service_account_json()?}),
        )
        .await?;
    let arm = format!("/subscriptions/{SUBSCRIPTION}/resourceGroups/dev-rg/providers/Microsoft.Compute/virtualMachines/web-01");
    let path = format!("projects/{GCP_PROJECT}/zones/us-central1-a/instances/batch-1");
    let mut stops = Vec::new();
    for (provider, account_id, connection, name, resource_type, resource_id, target) in [
        (
            "azure",
            SUBSCRIPTION,
            azure,
            "web-01",
            "Microsoft.Compute/virtualMachines",
            arm.clone(),
            json!({"provider": "azure", "type": "Instance", "id": "web-01", "location": "",
                   "account": SUBSCRIPTION, "resourceGroup": "dev-rg", "armId": arm}),
        ),
        (
            "gcp",
            GCP_PROJECT,
            gcp,
            "batch-1",
            "gce_instance",
            format!("//compute.googleapis.com/{path}"),
            json!({"provider": "gcp", "type": "Instance", "id": "batch-1",
                   "location": "us-central1-a", "account": GCP_PROJECT, "gcpScope": "zone"}),
        ),
    ] {
        let account = w
            .account(provider, account_id, "NonProduction", Some(connection))
            .await?;
        let resource = w
            .resource(
                name,
                provider,
                resource_type,
                account_id,
                "",
                &resource_id,
                json!({"Schedule": "office-hours"}),
            )
            .await?;
        stops.push(
            w.standing_stop(
                Some(schedule),
                account,
                connection,
                resource,
                provider,
                &resource_id,
                target,
                "2026-12-16T19:00:00Z",
            )
            .await?,
        );
    }
    let vm = arm.to_lowercase();
    w.fake
        .azure
        .lock()
        .insert(vm.clone(), "deallocated".to_string());
    w.fake
        .gcp
        .lock()
        .insert(path.clone(), "TERMINATED".to_string());

    *w.fake.no_room.lock() = true;
    w.run_on_thursday(&["08:00"]).await?;
    for stop in &stops {
        assert_eq!(w.action_state(*stop).await?.0, "Undoing");
    }
    w.engine.run_due(at("2026-12-17T08:01:00Z"), None).await?;
    for (stop, reason) in stops.iter().zip([
        "We do not have sufficient capacity for the requested VM size in this region.",
        "its zone may have no room for it just now.",
    ]) {
        let (status, failure) = w.action_state(*stop).await?;
        assert_eq!(status, "Applied");
        let failure = failure.unwrap_or_default();
        assert!(failure.contains("but it does not run"), "{failure}");
        assert!(failure.contains(reason), "{failure}");
    }

    // There is room five minutes later.
    *w.fake.no_room.lock() = false;
    w.run_on_thursday(&["08:05"]).await?;
    for stop in &stops {
        assert_eq!(w.action_state(*stop).await?, ("Ended".to_string(), None));
    }
    let running = (
        w.fake.azure.lock().get(&vm).cloned(),
        w.fake.gcp.lock().get(&path).cloned(),
    );
    assert_eq!(
        running,
        (Some("running".to_string()), Some("RUNNING".to_string()))
    );
    let summary = w.summary_of(schedule).await?;
    assert_eq!(summary["started"], json!(2));
    assert_eq!(summary["failed"], json!(0));
    Ok(())
}

/// A role that lets OneUptime in with any external id is not used: the stop fails saying
/// so, and no instance is touched. A resource that turned production before its stop was
/// made is left running.
#[tokio::test]
async fn a_role_without_the_external_id_condition_is_refused_and_production_is_held() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    *w.fake.trusted_external_id.lock() = None;
    let resource = w
        .resource(
            "dev-batch",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            "i-0ccccccccccccccc1",
            json!({"Schedule": "office-hours", "env": "dev"}),
        )
        .await?;
    w.fake
        .ec2
        .lock()
        .insert("i-0ccccccccccccccc1".to_string(), "running".to_string());
    let schedule = w.schedule(true, None).await?;
    w.engine
        .run_all_schedules(at("2026-12-16T20:00:00Z"), None)
        .await?;
    let (status, failure): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "status", "failureMessage" FROM "CloudSavingsAction"
           WHERE "cloudOffHoursScheduleId" = $1"#,
    )
    .bind(schedule)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(status, "Failed");
    let failure = failure.unwrap_or_default();
    assert!(
        failure.starts_with("This role lets OneUptime sign in without your project's external ID"),
        "{failure}"
    );
    assert_eq!(w.fake.aws_actions(), vec!["sts:AssumeRole".to_string()]);
    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0ccccccccccccccc1")
            .map(String::as_str),
        Some("running")
    );
    assert_eq!(w.summary_of(schedule).await?["failed"], json!(1));

    // An approved stop of a resource that is production now is held before its first step.
    let held = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudSavingsAction" ("_id", "createdAt", "updatedAt", "version",
               "projectId", "cloudAccountId", "cloudConnectionId", "cloudResourceId",
               "provider", "kind", "status", "origin", "resourceId", "undo",
               "monthlySavings", "currency", "target", "progress", "undoProgress", "nextStepAt")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'aws', 'StopInstance', 'Applying',
                   'Rule', 'i-0ccccccccccccccc1', 'Undoable', 12.5, 'USD',
                   '{"provider":"aws","type":"Instance","id":"i-0ccccccccccccccc1","location":"us-east-1","account":"123456789012"}'::jsonb,
                   '{}'::jsonb, '{}'::jsonb, $6)"#,
    )
    .bind(held)
    .bind(w.project_id)
    .bind(account)
    .bind(connection)
    .bind(resource)
    .bind(at("2026-12-16T20:00:00Z"))
    .execute(&w.pool)
    .await?;
    sqlx::query(r#"UPDATE "CloudResource" SET "cloudTags" = '{"env":"production"}'::jsonb WHERE "_id" = $1"#)
        .bind(resource)
        .execute(&w.pool)
        .await?;
    let asked = w.fake.seen().len();
    w.engine.run_due(at("2026-12-16T20:01:00Z"), None).await?;
    let (status, _) = w.action_state(held).await?;
    assert_eq!(status, "Proposed");
    assert_eq!(w.fake.seen().len(), asked);
    assert!(w
        .feed_types(resource)
        .await?
        .contains(&"SavingsActionProposed".to_string()));
    Ok(())
}

/// A start that waits on its cloud is taken again a minute later, and finishes; one that
/// waited an hour fails, saying to check the cloud's console.
#[tokio::test]
async fn steps_wait_on_the_cloud_and_give_up_after_an_hour() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let resource = w
        .resource(
            "dev-db",
            "aws",
            "AWS::RDS::DBInstance",
            AWS_ACCOUNT,
            "us-east-1",
            &format!("arn:aws:rds:us-east-1:{AWS_ACCOUNT}:db:dev-db"),
            json!({"env": "dev"}),
        )
        .await?;
    w.fake
        .rds
        .lock()
        .insert("dev-db".to_string(), "stopping".to_string());
    let insert = |id: Uuid, kind: &'static str, status: &'static str, undo_progress: Value| {
        let pool = w.pool.clone();
        let project = w.project_id;
        async move {
            sqlx::query(
                r#"INSERT INTO "CloudSavingsAction" ("_id", "createdAt", "updatedAt", "version",
                       "projectId", "cloudAccountId", "cloudConnectionId", "cloudResourceId",
                       "provider", "kind", "status", "origin", "resourceId", "undo",
                       "monthlySavings", "currency", "target", "progress", "undoProgress",
                       "nextStepAt", "appliedAt", "approvedByUserId")
                   VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'aws', $6, $7, 'Person',
                           'dev-db', 'Undoable', 30, 'USD',
                           '{"provider":"aws","type":"Database","id":"dev-db","location":"us-east-1","account":"123456789012"}'::jsonb,
                           '{"step":"done"}'::jsonb, $8, $9, $9, NULL)"#,
            )
            .bind(id)
            .bind(project)
            .bind(account)
            .bind(connection)
            .bind(resource)
            .bind(kind)
            .bind(status)
            .bind(undo_progress)
            .bind(at("2026-12-16T10:00:00Z"))
            .execute(&pool)
            .await
        }
    };
    let waiting = Uuid::new_v4();
    insert(
        waiting,
        "StopDatabase",
        "Undoing",
        json!({"from": "Applied"}),
    )
    .await?;
    w.engine.run_due(at("2026-12-16T10:00:00Z"), None).await?;
    let (progress, next): (Value, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "undoProgress", "nextStepAt" FROM "CloudSavingsAction" WHERE "_id" = $1"#,
    )
    .bind(waiting)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(progress, json!({"from": "Applied", "waits": 1}));
    assert_eq!(next, Some(at("2026-12-16T10:01:00Z")));
    assert_eq!(w.action_state(waiting).await?.0, "Undoing");

    // It stopped: the next step starts it, and the change is undone.
    w.fake
        .rds
        .lock()
        .insert("dev-db".to_string(), "stopped".to_string());
    w.engine.run_due(at("2026-12-16T10:01:00Z"), None).await?;
    assert_eq!(w.action_state(waiting).await?.0, "Undone");
    assert!(w
        .fake
        .aws_actions()
        .contains(&"rds:StartDBInstance".to_string()));
    assert_eq!(w.feed_types(resource).await?, vec!["SavingsActionUndone"]);

    // Waited an hour already: failed, back to made.
    w.fake
        .rds
        .lock()
        .insert("dev-db".to_string(), "stopping".to_string());
    let stuck = Uuid::new_v4();
    insert(
        stuck,
        "StopDatabase",
        "Undoing",
        json!({"from": "Applied", "waits": 60}),
    )
    .await?;
    w.engine.run_due(at("2026-12-16T11:00:00Z"), None).await?;
    let (status, failure) = w.action_state(stuck).await?;
    assert_eq!(status, "Applied");
    assert_eq!(
        failure.as_deref(),
        Some("Undo failed: Waiting for database dev-db to stop. It did not finish within an hour, so OneUptime stopped waiting; check it in your cloud's console.")
    );
    Ok(())
}

/// A gp2 volume is moved to gp3 as fast as gp2 made it - its IOPS and throughput asked for
/// with the type - and moved back to gp2 when the change is undone.
#[tokio::test]
async fn a_volume_is_moved_to_gp3_as_fast_as_it_was_and_back() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let id = "vol-0aaaaaaaaaaaaaaa1";
    let resource = w
        .resource(
            "logs",
            "aws",
            "AWS::EC2::Volume",
            AWS_ACCOUNT,
            "us-east-1",
            id,
            json!({"env": "dev"}),
        )
        .await?;
    w.fake.volumes.lock().insert(
        id.to_string(),
        Volume {
            status: "in-use".to_string(),
            volume_type: "gp2".to_string(),
            size: 500,
            iops: 1500,
            throughput: 250,
            zone: "us-east-1a".to_string(),
            tags: Vec::new(),
        },
    );
    let change = w
        .approved(
            &Change {
                account,
                connection,
                resource,
                provider: "aws",
                kind: "ChangeVolumeType",
                resource_id: id,
                to: Some("gp3"),
                final_snapshot: false,
                undo: "Undoable",
                target: json!({"provider": "aws", "type": "Volume", "id": id,
                               "location": "us-east-1", "account": AWS_ACCOUNT}),
            },
            "2026-12-16T10:00:00Z",
        )
        .await?;

    w.engine.run_due(at("2026-12-16T10:00:00Z"), None).await?;
    let row = w.change_row(change).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["summary"],
        "Changed volume vol-0aaaaaaaaaaaaaaa1 from gp2 to gp3 with 3000\u{a0}IOPS and 250\u{a0}MiB/s, as fast as it was. It stays in use while EBS changes it."
    );
    assert_eq!(row["progress"], json!({"previous": "gp2", "step": "done"}));
    assert_eq!(row["measurement"], "Measuring");
    assert_eq!(
        w.fake.aws_asked("ModifyVolume"),
        vec![fields(&[
            ("VolumeId", id),
            ("VolumeType", "gp3"),
            ("Iops", "3000"),
            ("Throughput", "250"),
        ])]
    );
    assert_eq!(
        w.fake
            .volumes
            .lock()
            .get(id)
            .map(|v| (v.volume_type.clone(), v.iops, v.throughput)),
        Some(("gp3".to_string(), 3000, 250))
    );
    assert_eq!(w.feed_types(resource).await?, vec!["SavingsActionApplied"]);

    // Undone: back to gp2, which takes its speed from its size, so none is asked for.
    w.undo_asked(change, "2026-12-16T11:00:00Z").await?;
    w.engine.run_due(at("2026-12-16T11:00:00Z"), None).await?;
    let row = w.change_row(change).await?;
    assert_eq!(row["status"], "Undone", "{row}");
    assert_eq!(
        row["summary"],
        "Changed volume vol-0aaaaaaaaaaaaaaa1 from gp3 to gp2. It stays in use while EBS changes it."
    );
    assert_eq!(
        row["undoProgress"],
        json!({"from": "Applied", "previous": "gp3", "step": "done"})
    );
    assert_eq!(
        w.fake.aws_asked("ModifyVolume").get(1),
        Some(&fields(&[("VolumeId", id), ("VolumeType", "gp2")]))
    );
    assert_eq!(
        w.feed_types(resource).await?,
        vec!["SavingsActionApplied", "SavingsActionUndone"]
    );
    Ok(())
}

/// An unattached volume is deleted only after a final snapshot of it is complete, and Undo
/// makes it again from that snapshot: in its zone, of its type and speed, with its tags.
#[tokio::test]
async fn a_volume_is_deleted_after_its_final_snapshot_and_made_again_from_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let id = "vol-0bbbbbbbbbbbbbbb1";
    let snapshot = "snap-0f1a2b3c4d5e6f701";
    let resource = w
        .resource(
            "data-old",
            "aws",
            "AWS::EC2::Volume",
            AWS_ACCOUNT,
            "us-east-1",
            id,
            json!({"env": "dev"}),
        )
        .await?;
    w.fake.volumes.lock().insert(
        id.to_string(),
        Volume {
            status: "available".to_string(),
            volume_type: "gp3".to_string(),
            size: 100,
            iops: 3000,
            throughput: 125,
            zone: "us-east-1a".to_string(),
            tags: vec![
                ("Name".to_string(), "data-old".to_string()),
                (
                    "aws:cloudformation:stack-name".to_string(),
                    "data".to_string(),
                ),
                ("team".to_string(), "web".to_string()),
            ],
        },
    );
    let change = w
        .approved(
            &Change {
                account,
                connection,
                resource,
                provider: "aws",
                kind: "DeleteVolume",
                resource_id: id,
                to: None,
                final_snapshot: true,
                undo: "FromSnapshot",
                target: json!({"provider": "aws", "type": "Volume", "id": id,
                               "location": "us-east-1", "account": AWS_ACCOUNT}),
            },
            "2026-12-16T10:00:00Z",
        )
        .await?;
    let change_text = change.to_string();
    let snapshot_name = format!(
        "oneuptime-final-vol-0bbbbbbbbbbbbbbb1-{}",
        &change.simple().to_string()[..8]
    );

    // The final snapshot is asked for, named and tagged as the change's, and waited for.
    w.engine.run_due(at("2026-12-16T10:00:00Z"), None).await?;
    let row = w.change_row(change).await?;
    assert_eq!(row["status"], "Applying", "{row}");
    assert_eq!(
        row["summary"],
        "Taking a final snapshot of volume vol-0bbbbbbbbbbbbbbb1 (snap-0f1a2b3c4d5e6f701) before deleting it."
    );
    assert_eq!(row["progress"]["step"], "wait-snapshot");
    assert_eq!(row["progress"]["snapshotId"], snapshot);
    assert_eq!(row["progress"]["waits"], 1);
    assert_eq!(
        row["progress"]["disk"],
        json!({
            "zone": "us-east-1a", "volumeType": "gp3", "size": 100, "iops": 3000,
            "throughput": 125, "encrypted": false, "kmsKeyId": "",
            "tags": ["[\"Name\",\"data-old\"]", "[\"team\",\"web\"]"],
        })
    );
    assert_eq!(
        w.fake.aws_asked("CreateSnapshot"),
        vec![fields(&[
            ("VolumeId", id),
            (
                "Description",
                &format!(
                    "Final snapshot OneUptime took before deleting {id} (savings action {change})."
                )
            ),
            ("TagSpecification.1.ResourceType", "snapshot"),
            ("TagSpecification.1.Tag.1.Key", "Name"),
            ("TagSpecification.1.Tag.1.Value", &snapshot_name),
            ("TagSpecification.1.Tag.2.Key", "oneuptime-savings-action"),
            ("TagSpecification.1.Tag.2.Value", &change_text),
        ])]
    );

    // Still pending a minute on: the volume is kept.
    w.engine.run_due(at("2026-12-16T10:01:00Z"), None).await?;
    let row = w.change_row(change).await?;
    assert_eq!(row["status"], "Applying");
    assert_eq!(row["progress"]["waits"], 2);
    assert_eq!(
        row["summary"],
        "Waiting for the final snapshot of volume vol-0bbbbbbbbbbbbbbb1 (snap-0f1a2b3c4d5e6f701) to complete."
    );
    assert!(w.fake.aws_asked("DeleteVolume").is_empty());
    assert!(w.fake.volumes.lock().contains_key(id));

    // Complete: the volume is deleted.
    w.fake
        .snapshots
        .lock()
        .insert(snapshot.to_string(), "completed".to_string());
    w.engine.run_due(at("2026-12-16T10:02:00Z"), None).await?;
    let row = w.change_row(change).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["summary"],
        "Deleted volume vol-0bbbbbbbbbbbbbbb1, after a final snapshot (snap-0f1a2b3c4d5e6f701) it can be made again from."
    );
    assert_eq!(
        w.fake.aws_asked("DeleteVolume"),
        vec![fields(&[("VolumeId", id)])]
    );
    assert!(!w.fake.volumes.lock().contains_key(id));

    // Undone: made again from the snapshot, once, as it was.
    w.undo_asked(change, "2026-12-16T11:00:00Z").await?;
    w.engine.run_due(at("2026-12-16T11:00:00Z"), None).await?;
    let row = w.change_row(change).await?;
    assert_eq!(row["status"], "Undone", "{row}");
    assert_eq!(
        row["summary"],
        "Made volume vol-0bbbbbbbbbbbbbbb1 again from its final snapshot snap-0f1a2b3c4d5e6f701, as vol-0e1d2c3b4a5968701 in us-east-1a. Attach it where it was used."
    );
    assert_eq!(
        row["undoProgress"],
        json!({"from": "Applied", "restoredId": "vol-0e1d2c3b4a5968701", "step": "done"})
    );
    assert_eq!(
        w.fake.aws_asked("CreateVolume"),
        vec![fields(&[
            ("AvailabilityZone", "us-east-1a"),
            ("SnapshotId", snapshot),
            ("VolumeType", "gp3"),
            ("ClientToken", &format!("oneuptime-restore-{change}")),
            ("Iops", "3000"),
            ("Throughput", "125"),
            ("TagSpecification.1.ResourceType", "volume"),
            ("TagSpecification.1.Tag.1.Key", "Name"),
            ("TagSpecification.1.Tag.1.Value", "data-old"),
            ("TagSpecification.1.Tag.2.Key", "team"),
            ("TagSpecification.1.Tag.2.Value", "web"),
            ("TagSpecification.1.Tag.3.Key", "oneuptime-savings-action"),
            ("TagSpecification.1.Tag.3.Value", &change_text),
        ])]
    );
    assert_eq!(
        w.feed_types(resource).await?,
        vec!["SavingsActionApplied", "SavingsActionUndone"]
    );
    Ok(())
}

/// A snapshot is deleted and an Elastic IP released, for good: an address associated since
/// it was found is kept, and an undo of a deletion fails saying why without AWS being
/// asked to change anything.
#[tokio::test]
async fn snapshots_and_addresses_are_cleaned_up_for_good() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let snapshot = "snap-0ccccccccccccccc1";
    let free = "eipalloc-0ddddddddddddddd1";
    let held = "eipalloc-0ddddddddddddddd2";
    w.fake
        .snapshots
        .lock()
        .insert(snapshot.to_string(), "completed".to_string());
    w.fake
        .addresses
        .lock()
        .insert(free.to_string(), ("203.0.113.10".to_string(), None));
    w.fake.addresses.lock().insert(
        held.to_string(),
        (
            "203.0.113.11".to_string(),
            Some("i-0eeeeeeeeeeeeeee1".to_string()),
        ),
    );
    let mut changes = Vec::new();
    for (name, resource_type, target_type, kind, id) in [
        (
            "old-backup",
            "AWS::EC2::Snapshot",
            "Snapshot",
            "DeleteSnapshot",
            snapshot,
        ),
        (
            "spare-ip",
            "AWS::EC2::EIP",
            "Address",
            "ReleaseAddress",
            free,
        ),
        ("web-ip", "AWS::EC2::EIP", "Address", "ReleaseAddress", held),
    ] {
        let resource = w
            .resource(
                name,
                "aws",
                resource_type,
                AWS_ACCOUNT,
                "us-east-1",
                id,
                json!({}),
            )
            .await?;
        let change = w
            .approved(
                &Change {
                    account,
                    connection,
                    resource,
                    provider: "aws",
                    kind,
                    resource_id: id,
                    to: None,
                    final_snapshot: false,
                    undo: "Never",
                    target: json!({"provider": "aws", "type": target_type, "id": id,
                                   "location": "us-east-1", "account": AWS_ACCOUNT}),
                },
                "2026-12-16T10:00:00Z",
            )
            .await?;
        changes.push((change, resource));
    }
    let [(deleted, _), (released, _), (kept, kept_resource)] = changes[..] else {
        return Err("three changes were asked for".into());
    };

    w.engine.run_due(at("2026-12-16T10:00:00Z"), None).await?;
    let row = w.change_row(deleted).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(row["summary"], "Deleted snapshot snap-0ccccccccccccccc1.");
    assert_eq!(
        w.fake.aws_asked("DeleteSnapshot"),
        vec![fields(&[("SnapshotId", snapshot)])]
    );
    assert!(w.fake.snapshots.lock().is_empty());
    let row = w.change_row(released).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["summary"],
        "Released address 203.0.113.10 (eipalloc-0ddddddddddddddd1). It goes back to AWS and cannot be had again."
    );
    let row = w.change_row(kept).await?;
    assert_eq!(row["status"], "Failed", "{row}");
    assert_eq!(
        row["failureMessage"],
        "Address 203.0.113.11 is associated with i-0eeeeeeeeeeeeeee1 now, so it was not released."
    );
    assert_eq!(
        w.fake.aws_asked("ReleaseAddress"),
        vec![fields(&[("AllocationId", free)])]
    );
    assert!(w.fake.addresses.lock().contains_key(held));
    assert!(!w.fake.addresses.lock().contains_key(free));
    assert_eq!(
        w.feed_types(kept_resource).await?,
        vec!["SavingsActionFailed"]
    );

    // An undo of the deletion (the Dashboard offers none) fails, and nothing is changed.
    w.undo_asked(deleted, "2026-12-16T11:00:00Z").await?;
    let asked = w.fake.aws_actions().len();
    w.engine.run_due(at("2026-12-16T11:00:00Z"), None).await?;
    let row = w.change_row(deleted).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["failureMessage"],
        "Undo failed: This change cannot be undone: what it deleted or released is gone."
    );
    assert!(w.fake.aws_actions()[asked..]
        .iter()
        .all(|action| action.starts_with("sts:")));
    Ok(())
}

/// A resize stops a running instance, changes its type and starts it again, and Undo sizes
/// it back the same way; a type AWS will not make leaves the instance running as it was. A
/// database's class is changed at once, and changed back once the database is available.
#[tokio::test]
async fn resizes_stop_change_and_start_again_and_are_sized_back() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    w.grant_resizes(connection).await?;
    let id = "i-0fffffffffffffff1";
    let resource = w
        .resource(
            "big-api",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            id,
            json!({"env": "dev"}),
        )
        .await?;
    w.fake
        .ec2
        .lock()
        .insert(id.to_string(), "running".to_string());
    w.fake
        .ec2_types
        .lock()
        .insert(id.to_string(), "m5.2xlarge".to_string());
    let instance = |id: &str| {
        json!({"provider": "aws", "type": "Instance", "id": id, "location": "us-east-1",
               "account": AWS_ACCOUNT})
    };
    let change = w
        .approved(
            &Change {
                account,
                connection,
                resource,
                provider: "aws",
                kind: "ResizeInstance",
                resource_id: id,
                to: Some("m5.xlarge"),
                final_snapshot: false,
                undo: "Undoable",
                target: instance(id),
            },
            "2026-12-16T10:00:00Z",
        )
        .await?;

    // Stopped first...
    w.engine.run_due(at("2026-12-16T10:00:00Z"), None).await?;
    let row = w.change_row(change).await?;
    assert_eq!(row["status"], "Applying", "{row}");
    assert_eq!(
        row["summary"],
        "Stopping instance i-0fffffffffffffff1 to resize it to m5.xlarge."
    );
    assert_eq!(
        row["progress"],
        json!({"previous": "m5.2xlarge", "wasRunning": true, "step": "wait-stopped", "waits": 1})
    );
    assert_eq!(
        w.fake.aws_asked("StopInstances"),
        vec![fields(&[("InstanceId.1", id)])]
    );
    assert!(w.fake.aws_asked("ModifyInstanceAttribute").is_empty());

    // ...then, stopped, its type is changed and it is started again.
    w.engine.run_due(at("2026-12-16T10:01:00Z"), None).await?;
    let row = w.change_row(change).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["summary"],
        "Resized instance i-0fffffffffffffff1 from m5.2xlarge to m5.xlarge, and started it again."
    );
    assert_eq!(
        w.fake.aws_asked("ModifyInstanceAttribute"),
        vec![fields(&[
            ("InstanceId", id),
            ("InstanceType.Value", "m5.xlarge")
        ])]
    );
    assert_eq!(
        w.fake.ec2_types.lock().get(id).map(String::as_str),
        Some("m5.xlarge")
    );
    assert_eq!(
        w.fake.ec2.lock().get(id).map(String::as_str),
        Some("running")
    );

    // Undone: sized back the same way.
    w.undo_asked(change, "2026-12-16T11:00:00Z").await?;
    w.engine.run_due(at("2026-12-16T11:00:00Z"), None).await?;
    assert_eq!(w.change_row(change).await?["status"], "Undoing");
    w.engine.run_due(at("2026-12-16T11:01:00Z"), None).await?;
    let row = w.change_row(change).await?;
    assert_eq!(row["status"], "Undone", "{row}");
    assert_eq!(
        row["summary"],
        "Resized instance i-0fffffffffffffff1 from m5.xlarge to m5.2xlarge, and started it again."
    );
    assert_eq!(
        w.fake.aws_asked("ModifyInstanceAttribute").get(1),
        Some(&fields(&[
            ("InstanceId", id),
            ("InstanceType.Value", "m5.2xlarge")
        ]))
    );
    assert_eq!(
        w.fake.ec2_types.lock().get(id).map(String::as_str),
        Some("m5.2xlarge")
    );
    assert_eq!(
        w.fake.ec2.lock().get(id).map(String::as_str),
        Some("running")
    );

    // A type AWS will not make: the instance is started again, as it was.
    let other = "i-0fffffffffffffff2";
    let other_resource = w
        .resource(
            "other-api",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            other,
            json!({"env": "dev"}),
        )
        .await?;
    w.fake
        .ec2
        .lock()
        .insert(other.to_string(), "running".to_string());
    w.fake
        .ec2_types
        .lock()
        .insert(other.to_string(), "m5.large".to_string());
    *w.fake.refused_type.lock() = Some("u-6tb1.metal".to_string());
    let refused = w
        .approved(
            &Change {
                account,
                connection,
                resource: other_resource,
                provider: "aws",
                kind: "ResizeInstance",
                resource_id: other,
                to: Some("u-6tb1.metal"),
                final_snapshot: false,
                undo: "Undoable",
                target: instance(other),
            },
            "2026-12-16T12:00:00Z",
        )
        .await?;
    w.engine.run_due(at("2026-12-16T12:00:00Z"), None).await?;
    w.engine.run_due(at("2026-12-16T12:01:00Z"), None).await?;
    let row = w.change_row(refused).await?;
    assert_eq!(row["status"], "Failed", "{row}");
    assert_eq!(
        row["failureMessage"],
        "AWS would not make instance i-0fffffffffffffff2 a u-6tb1.metal, so it was left a m5.large and started again. The instance type 'u-6tb1.metal' is not supported in your requested Availability Zone."
    );
    assert_eq!(
        w.fake.ec2.lock().get(other).map(String::as_str),
        Some("running")
    );
    assert_eq!(
        w.fake.ec2_types.lock().get(other).map(String::as_str),
        Some("m5.large")
    );

    // A database's class: changed at once.
    let database = w
        .resource(
            "orders-db",
            "aws",
            "AWS::RDS::DBInstance",
            AWS_ACCOUNT,
            "us-east-1",
            &format!("arn:aws:rds:us-east-1:{AWS_ACCOUNT}:db:orders-db"),
            json!({"env": "dev"}),
        )
        .await?;
    w.fake
        .rds
        .lock()
        .insert("orders-db".to_string(), "available".to_string());
    w.fake
        .rds_classes
        .lock()
        .insert("orders-db".to_string(), "db.m5.2xlarge".to_string());
    let resize = w
        .approved(
            &Change {
                account,
                connection,
                resource: database,
                provider: "aws",
                kind: "ResizeDatabase",
                resource_id: "orders-db",
                to: Some("db.m5.xlarge"),
                final_snapshot: false,
                undo: "Undoable",
                target: json!({"provider": "aws", "type": "Database", "id": "orders-db",
                               "location": "us-east-1", "account": AWS_ACCOUNT}),
            },
            "2026-12-16T13:00:00Z",
        )
        .await?;
    w.engine.run_due(at("2026-12-16T13:00:00Z"), None).await?;
    let row = w.change_row(resize).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["summary"],
        "Resizing database orders-db from db.m5.2xlarge to db.m5.xlarge: it restarts in the next few minutes."
    );
    assert_eq!(
        row["progress"],
        json!({"previous": "db.m5.2xlarge", "step": "done"})
    );
    let modify = |class: &str| {
        fields(&[
            ("DBInstanceIdentifier", "orders-db"),
            ("DBInstanceClass", class),
            ("ApplyImmediately", "true"),
        ])
    };
    assert_eq!(
        w.fake.aws_asked("ModifyDBInstance"),
        vec![modify("db.m5.xlarge")]
    );

    // Undone while RDS still modifies it: refused saying so, and the change stands.
    w.undo_asked(resize, "2026-12-16T13:01:00Z").await?;
    w.engine.run_due(at("2026-12-16T13:01:00Z"), None).await?;
    let row = w.change_row(resize).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["failureMessage"],
        "Undo failed: Database orders-db is modifying, so it cannot be resized now. Try again once it is available."
    );
    assert_eq!(w.fake.aws_asked("ModifyDBInstance").len(), 1);

    // Available again: changed back.
    w.fake
        .rds
        .lock()
        .insert("orders-db".to_string(), "available".to_string());
    w.undo_asked(resize, "2026-12-16T13:30:00Z").await?;
    w.engine.run_due(at("2026-12-16T13:30:00Z"), None).await?;
    let row = w.change_row(resize).await?;
    assert_eq!(row["status"], "Undone", "{row}");
    assert_eq!(
        w.fake.aws_asked("ModifyDBInstance"),
        vec![modify("db.m5.xlarge"), modify("db.m5.2xlarge")]
    );
    Ok(())
}

/// In Azure: a VM is resized, and sized back; an unattached disk is deleted once its final
/// snapshot has been made, and made again from it; a snapshot is deleted and a public IP
/// released, and one still associated is kept.
#[tokio::test]
async fn azure_changes_are_made_and_taken_back_through_resource_manager() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let connection = w
        .connection(
            "azure",
            json!({
                "tenantId": "contoso.onmicrosoft.com",
                "clientId": "11111111-2222-3333-4444-555555555555",
                "savingsActions": "resize",
            }),
            json!({"clientSecret": "app-secret"}),
        )
        .await?;
    let account = w
        .account("azure", SUBSCRIPTION, "NonProduction", Some(connection))
        .await?;
    let group = format!("/subscriptions/{SUBSCRIPTION}/resourceGroups/dev-rg/providers");
    let target = |target_type: &str, name: &str, arm: &str| {
        json!({"provider": "azure", "type": target_type, "id": name, "location": "westeurope",
               "account": SUBSCRIPTION, "resourceGroup": "dev-rg", "armId": arm})
    };

    // A VM resized, and sized back.
    let vm = format!("{group}/Microsoft.Compute/virtualMachines/web-01");
    let vm_resource = w
        .resource(
            "web-01",
            "azure",
            "Microsoft.Compute/virtualMachines",
            SUBSCRIPTION,
            "westeurope",
            &vm,
            json!({}),
        )
        .await?;
    w.fake
        .azure
        .lock()
        .insert(vm.to_lowercase(), "running".to_string());
    w.fake
        .azure_sizes
        .lock()
        .insert(vm.to_lowercase(), "Standard_D4s_v5".to_string());
    let resize = w
        .approved(
            &Change {
                account,
                connection,
                resource: vm_resource,
                provider: "azure",
                kind: "ResizeInstance",
                resource_id: &vm,
                to: Some("Standard_D2s_v5"),
                final_snapshot: false,
                undo: "Undoable",
                target: target("Instance", "web-01", &vm),
            },
            "2026-12-16T10:00:00Z",
        )
        .await?;
    w.engine.run_due(at("2026-12-16T10:00:00Z"), None).await?;
    let row = w.change_row(resize).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["summary"],
        "Resized VM web-01 from Standard_D4s_v5 to Standard_D2s_v5. Azure restarts it to do so."
    );
    assert_eq!(
        w.fake.changes_asked(),
        vec![(
            format!("PATCH /azure{vm}"),
            json!({"properties": {"hardwareProfile": {"vmSize": "Standard_D2s_v5"}}})
        )]
    );
    w.undo_asked(resize, "2026-12-16T10:30:00Z").await?;
    w.engine.run_due(at("2026-12-16T10:30:00Z"), None).await?;
    let row = w.change_row(resize).await?;
    assert_eq!(row["status"], "Undone", "{row}");
    assert_eq!(
        row["summary"],
        "Resized VM web-01 from Standard_D2s_v5 to Standard_D4s_v5. Azure restarts it to do so."
    );
    assert_eq!(
        w.fake
            .azure_sizes
            .lock()
            .get(&vm.to_lowercase())
            .map(String::as_str),
        Some("Standard_D4s_v5")
    );

    // A disk deleted after its final snapshot, and made again from it.
    let disk = format!("{group}/Microsoft.Compute/disks/data-old");
    let disk_resource = w
        .resource(
            "data-old",
            "azure",
            "Microsoft.Compute/disks",
            SUBSCRIPTION,
            "westeurope",
            &disk,
            json!({"team": "web"}),
        )
        .await?;
    w.fake.arm.lock().insert(
        disk.to_lowercase(),
        json!({
            "name": "data-old", "location": "westeurope", "sku": {"name": "Premium_LRS"},
            "zones": ["1"], "tags": {"team": "web"}, "managedBy": null,
            "properties": {"diskState": "Unattached", "diskSizeGB": 128},
        }),
    );
    let delete = w
        .approved(
            &Change {
                account,
                connection,
                resource: disk_resource,
                provider: "azure",
                kind: "DeleteVolume",
                resource_id: &disk,
                to: None,
                final_snapshot: true,
                undo: "FromSnapshot",
                target: target("Volume", "data-old", &disk),
            },
            "2026-12-16T11:00:00Z",
        )
        .await?;
    let final_name = format!(
        "oneuptime-final-data-old-{}",
        &delete.simple().to_string()[..8]
    );
    let final_arm = format!("{group}/Microsoft.Compute/snapshots/{final_name}");
    let before = w.fake.changes_asked().len();
    w.engine.run_due(at("2026-12-16T11:00:00Z"), None).await?;
    let row = w.change_row(delete).await?;
    assert_eq!(row["status"], "Applying", "{row}");
    assert_eq!(
        row["summary"],
        format!("Taking a final snapshot of disk data-old ({final_name}) before deleting it.")
    );
    assert_eq!(
        row["progress"]["disk"],
        json!({"location": "westeurope", "skuName": "Premium_LRS", "zones": ["1"],
               "tags": {"team": "web"}, "diskSizeGB": 128})
    );
    assert_eq!(
        w.fake.changes_asked()[before..],
        [(
            format!("PUT /azure{final_arm}"),
            json!({
                "location": "westeurope",
                "sku": {"name": "Standard_LRS"},
                "tags": {"oneuptime-savings-action": delete.to_string()},
                "properties": {
                    "creationData": {"createOption": "Copy", "sourceResourceId": disk},
                    "incremental": true,
                },
            })
        )]
    );
    // Azure is still making it: the disk is kept.
    w.engine.run_due(at("2026-12-16T11:01:00Z"), None).await?;
    assert_eq!(w.change_row(delete).await?["status"], "Applying");
    assert!(w.fake.arm.lock().contains_key(&disk.to_lowercase()));
    if let Some(made) = w.fake.arm.lock().get_mut(&final_arm.to_lowercase()) {
        made["properties"]["provisioningState"] = json!("Succeeded");
    }
    w.engine.run_due(at("2026-12-16T11:02:00Z"), None).await?;
    let row = w.change_row(delete).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["summary"],
        format!("Deleted disk data-old, after a final snapshot ({final_name}) it can be made again from.")
    );
    assert!(!w.fake.arm.lock().contains_key(&disk.to_lowercase()));
    assert_eq!(
        w.fake.changes_asked().last(),
        Some(&(format!("DELETE /azure{disk}"), Value::Null))
    );
    w.undo_asked(delete, "2026-12-16T12:00:00Z").await?;
    let before = w.fake.changes_asked().len();
    w.engine.run_due(at("2026-12-16T12:00:00Z"), None).await?;
    let row = w.change_row(delete).await?;
    assert_eq!(row["status"], "Undone", "{row}");
    assert_eq!(
        row["summary"],
        format!("Made disk data-old again from its final snapshot {final_name}, in westeurope. Attach it where it was used.")
    );
    assert_eq!(row["undoProgress"]["restoredId"], disk);
    assert_eq!(
        w.fake.changes_asked()[before..],
        [(
            format!("PUT /azure{disk}"),
            json!({
                "location": "westeurope",
                "sku": {"name": "Premium_LRS"},
                "zones": ["1"],
                "tags": {"team": "web", "oneuptime-savings-action": delete.to_string()},
                "properties": {
                    "creationData": {"createOption": "Copy", "sourceResourceId": final_arm},
                },
            })
        )]
    );

    // A snapshot deleted, a public IP released, and one still associated kept.
    let snapshot = format!("{group}/Microsoft.Compute/snapshots/old-snap");
    let free_ip = format!("{group}/Microsoft.Network/publicIPAddresses/spare-ip");
    let held_ip = format!("{group}/Microsoft.Network/publicIPAddresses/web-ip");
    w.fake.arm.lock().insert(
        snapshot.to_lowercase(),
        json!({"name": "old-snap", "properties": {"provisioningState": "Succeeded"}}),
    );
    w.fake.arm.lock().insert(
        free_ip.to_lowercase(),
        json!({"name": "spare-ip", "properties": {"ipAddress": "20.50.60.70"}}),
    );
    w.fake.arm.lock().insert(
        held_ip.to_lowercase(),
        json!({"name": "web-ip", "properties": {
            "ipAddress": "20.50.60.71",
            "ipConfiguration": {"id": format!("{group}/Microsoft.Network/networkInterfaces/web-nic/ipConfigurations/ipconfig1")},
        }}),
    );
    let mut changes = Vec::new();
    for (name, arm, target_type, kind) in [
        ("old-snap", &snapshot, "Snapshot", "DeleteSnapshot"),
        ("spare-ip", &free_ip, "Address", "ReleaseAddress"),
        ("web-ip", &held_ip, "Address", "ReleaseAddress"),
    ] {
        let resource = w
            .resource(
                name,
                "azure",
                "Microsoft.Network/publicIPAddresses",
                SUBSCRIPTION,
                "westeurope",
                arm,
                json!({}),
            )
            .await?;
        changes.push(
            w.approved(
                &Change {
                    account,
                    connection,
                    resource,
                    provider: "azure",
                    kind,
                    resource_id: arm,
                    to: None,
                    final_snapshot: false,
                    undo: "Never",
                    target: target(target_type, name, arm),
                },
                "2026-12-16T13:00:00Z",
            )
            .await?,
        );
    }
    let before = w.fake.changes_asked().len();
    w.engine.run_due(at("2026-12-16T13:00:00Z"), None).await?;
    let row = w.change_row(changes[0]).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(row["summary"], "Deleted snapshot old-snap.");
    let row = w.change_row(changes[1]).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["summary"],
        "Released public IP spare-ip (20.50.60.70): its address goes back to Azure and cannot be had again."
    );
    let row = w.change_row(changes[2]).await?;
    assert_eq!(row["status"], "Failed", "{row}");
    assert_eq!(
        row["failureMessage"],
        "Public IP web-ip (20.50.60.71) is associated with web-nic now, so it was not released."
    );
    let mut deleted: Vec<String> = w.fake.changes_asked()[before..]
        .iter()
        .map(|(asked, _)| asked.clone())
        .collect();
    deleted.sort();
    let mut expected = vec![
        format!("DELETE /azure{snapshot}"),
        format!("DELETE /azure{free_ip}"),
    ];
    expected.sort();
    assert_eq!(deleted, expected);
    assert!(w.fake.arm.lock().contains_key(&held_ip.to_lowercase()));
    Ok(())
}

/// In Google Cloud: an instance is resized - stopped, its machine type set, started again
/// once it has it - and sized back; an unattached disk is deleted once its final snapshot
/// is ready, and made again from it; an address is released and an image deleted.
#[tokio::test]
async fn google_cloud_changes_are_made_and_taken_back_through_compute_engine() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let connection = w
        .connection(
            "gcp",
            json!({"projectIds": GCP_PROJECT, "savingsActions": "resize"}),
            json!({"serviceAccountJson": service_account_json()?}),
        )
        .await?;
    let account = w
        .account("gcp", GCP_PROJECT, "NonProduction", Some(connection))
        .await?;
    let zone = format!("projects/{GCP_PROJECT}/zones/us-central1-a");
    let target = |target_type: &str, name: &str, location: &str, scope: &str| {
        json!({"provider": "gcp", "type": target_type, "id": name, "location": location,
               "account": GCP_PROJECT, "gcpScope": scope})
    };

    // An instance resized, and sized back.
    let instance = format!("{zone}/instances/web-1");
    let instance_resource = w
        .resource(
            "web-1",
            "gcp",
            "gce_instance",
            GCP_PROJECT,
            "us-central1",
            &format!("//compute.googleapis.com/{instance}"),
            json!({}),
        )
        .await?;
    w.fake
        .gcp
        .lock()
        .insert(instance.clone(), "RUNNING".to_string());
    w.fake
        .gcp_types
        .lock()
        .insert(instance.clone(), "e2-standard-4".to_string());
    let resize = w
        .approved(
            &Change {
                account,
                connection,
                resource: instance_resource,
                provider: "gcp",
                kind: "ResizeInstance",
                resource_id: "web-1",
                to: Some("e2-standard-2"),
                final_snapshot: false,
                undo: "Undoable",
                target: target("Instance", "web-1", "us-central1-a", "zone"),
            },
            "2026-12-16T10:00:00Z",
        )
        .await?;
    w.engine.run_due(at("2026-12-16T10:00:00Z"), None).await?;
    let row = w.change_row(resize).await?;
    assert_eq!(row["status"], "Applying", "{row}");
    assert_eq!(
        row["summary"],
        "Stopping instance web-1 to resize it to e2-standard-2."
    );
    assert_eq!(
        row["progress"],
        json!({"previous": "e2-standard-4", "wasRunning": true, "step": "wait-stopped", "waits": 1})
    );
    w.engine.run_due(at("2026-12-16T10:01:00Z"), None).await?;
    let row = w.change_row(resize).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["summary"],
        "Resized instance web-1 from e2-standard-4 to e2-standard-2, and started it again."
    );
    assert_eq!(
        w.fake.changes_asked(),
        vec![
            (format!("POST /gcp/{instance}/stop"), Value::Null),
            (
                format!("POST /gcp/{instance}/setMachineType"),
                json!({"machineType": "zones/us-central1-a/machineTypes/e2-standard-2"})
            ),
            (format!("POST /gcp/{instance}/start"), Value::Null),
        ]
    );
    w.undo_asked(resize, "2026-12-16T10:30:00Z").await?;
    w.engine.run_due(at("2026-12-16T10:30:00Z"), None).await?;
    w.engine.run_due(at("2026-12-16T10:31:00Z"), None).await?;
    let row = w.change_row(resize).await?;
    assert_eq!(row["status"], "Undone", "{row}");
    assert_eq!(
        row["summary"],
        "Resized instance web-1 from e2-standard-2 to e2-standard-4, and started it again."
    );
    assert_eq!(
        w.fake.gcp_types.lock().get(&instance).map(String::as_str),
        Some("e2-standard-4")
    );
    assert_eq!(
        w.fake.gcp.lock().get(&instance).map(String::as_str),
        Some("RUNNING")
    );

    // A disk deleted after its final snapshot, and made again from it.
    let disk = format!("{zone}/disks/data-old");
    let disk_resource = w
        .resource(
            "data-old",
            "gcp",
            "gce_disk",
            GCP_PROJECT,
            "us-central1",
            &format!("//compute.googleapis.com/{disk}"),
            json!({}),
        )
        .await?;
    w.fake.compute.lock().insert(
        disk.clone(),
        json!({
            "name": "data-old", "status": "READY", "sizeGb": "100",
            "type": format!("https://www.googleapis.com/compute/v1/{zone}/diskTypes/pd-ssd"),
            "labels": {"team": "web"},
        }),
    );
    let delete = w
        .approved(
            &Change {
                account,
                connection,
                resource: disk_resource,
                provider: "gcp",
                kind: "DeleteVolume",
                resource_id: "data-old",
                to: None,
                final_snapshot: true,
                undo: "FromSnapshot",
                target: target("Volume", "data-old", "us-central1-a", "zone"),
            },
            "2026-12-16T11:00:00Z",
        )
        .await?;
    let final_name = format!(
        "oneuptime-final-data-old-{}",
        &delete.simple().to_string()[..8]
    );
    let final_path = format!("projects/{GCP_PROJECT}/global/snapshots/{final_name}");
    let before = w.fake.changes_asked().len();
    w.engine.run_due(at("2026-12-16T11:00:00Z"), None).await?;
    let row = w.change_row(delete).await?;
    assert_eq!(row["status"], "Applying", "{row}");
    assert_eq!(
        row["summary"],
        format!("Taking a final snapshot of disk data-old ({final_name}) before deleting it.")
    );
    assert_eq!(
        row["progress"]["disk"],
        json!({"type": "pd-ssd", "sizeGb": 100, "labels": {"team": "web"}, "replicaZones": []})
    );
    assert_eq!(
        w.fake.changes_asked()[before..],
        [(
            format!("POST /gcp/{disk}/createSnapshot"),
            json!({
                "name": final_name,
                "description": format!("Final snapshot OneUptime took before deleting data-old (savings action {delete})."),
                "labels": {"oneuptime-savings-action": delete.to_string()},
            })
        )]
    );
    // Google is still making it: the disk is kept.
    w.engine.run_due(at("2026-12-16T11:01:00Z"), None).await?;
    assert_eq!(w.change_row(delete).await?["progress"]["waits"], 2);
    assert!(w.fake.compute.lock().contains_key(&disk));
    if let Some(made) = w.fake.compute.lock().get_mut(&final_path) {
        made["status"] = json!("READY");
    }
    w.engine.run_due(at("2026-12-16T11:02:00Z"), None).await?;
    let row = w.change_row(delete).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["summary"],
        format!("Deleted disk data-old, after a final snapshot ({final_name}) it can be made again from.")
    );
    assert!(!w.fake.compute.lock().contains_key(&disk));
    w.undo_asked(delete, "2026-12-16T12:00:00Z").await?;
    let before = w.fake.changes_asked().len();
    w.engine.run_due(at("2026-12-16T12:00:00Z"), None).await?;
    let row = w.change_row(delete).await?;
    assert_eq!(row["status"], "Undone", "{row}");
    assert_eq!(
        row["summary"],
        format!("Made disk data-old again from its final snapshot {final_name}, in us-central1-a. Attach it where it was used.")
    );
    assert_eq!(row["undoProgress"]["restoredId"], "data-old");
    assert_eq!(
        w.fake.changes_asked()[before..],
        [(
            format!("POST /gcp/{zone}/disks"),
            json!({
                "name": "data-old",
                "sourceSnapshot": format!("global/snapshots/{final_name}"),
                "type": "zones/us-central1-a/diskTypes/pd-ssd",
                "sizeGb": "100",
                "labels": {"team": "web", "oneuptime-savings-action": delete.to_string()},
            })
        )]
    );
    assert!(w.fake.compute.lock().contains_key(&disk));

    // An address released and an image deleted.
    let address = format!("projects/{GCP_PROJECT}/regions/us-central1/addresses/spare-ip");
    let image = format!("projects/{GCP_PROJECT}/global/images/old-image");
    w.fake.compute.lock().insert(
        address.clone(),
        json!({"name": "spare-ip", "address": "34.120.1.2", "status": "RESERVED"}),
    );
    w.fake.compute.lock().insert(
        image.clone(),
        json!({"name": "old-image", "status": "READY"}),
    );
    let mut changes = Vec::new();
    for (name, kind, made) in [
        (
            "spare-ip",
            "ReleaseAddress",
            target("Address", "spare-ip", "us-central1", "region"),
        ),
        (
            "old-image",
            "DeleteImage",
            target("Image", "old-image", "", "global"),
        ),
    ] {
        let resource = w
            .resource(
                name,
                "gcp",
                "compute.googleapis.com/Address",
                GCP_PROJECT,
                "us-central1",
                name,
                json!({}),
            )
            .await?;
        changes.push(
            w.approved(
                &Change {
                    account,
                    connection,
                    resource,
                    provider: "gcp",
                    kind,
                    resource_id: name,
                    to: None,
                    final_snapshot: false,
                    undo: "Never",
                    target: made,
                },
                "2026-12-16T13:00:00Z",
            )
            .await?,
        );
    }
    let before = w.fake.changes_asked().len();
    w.engine.run_due(at("2026-12-16T13:00:00Z"), None).await?;
    let row = w.change_row(changes[0]).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(
        row["summary"],
        "Released address spare-ip (34.120.1.2): it goes back to Google Cloud and cannot be had again."
    );
    let row = w.change_row(changes[1]).await?;
    assert_eq!(row["status"], "Applied", "{row}");
    assert_eq!(row["summary"], "Deleted image old-image.");
    let mut deleted: Vec<String> = w.fake.changes_asked()[before..]
        .iter()
        .map(|(asked, _)| asked.clone())
        .collect();
    deleted.sort();
    assert_eq!(
        deleted,
        vec![
            format!("DELETE /gcp/{image}"),
            format!("DELETE /gcp/{address}")
        ]
    );
    assert!(!w.fake.compute.lock().contains_key(&address));
    assert!(!w.fake.compute.lock().contains_key(&image));
    Ok(())
}

/// A start a schedule claimed is its own to step: the step job does not take it at the
/// same time (a second step would find the machine already starting and could record the
/// stop as never made), unless the claimer died and its lease ran out.
#[tokio::test]
async fn a_claimed_start_is_left_to_its_claimer_until_the_lease_runs_out() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let resource = w
        .resource(
            "dev-cache",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            "i-0ddddddddddddddd1",
            json!({"env": "dev"}),
        )
        .await?;
    w.fake
        .ec2
        .lock()
        .insert("i-0ddddddddddddddd1".to_string(), "stopped".to_string());
    let schedule = w.schedule(true, Some(json!({"runningNow": false}))).await?;
    let stop = w
        .standing_stop(
            Some(schedule),
            account,
            connection,
            resource,
            "aws",
            "i-0ddddddddddddddd1",
            json!({"provider": "aws", "type": "Instance", "id": "i-0ddddddddddddddd1",
                   "location": "us-east-1", "account": AWS_ACCOUNT}),
            "2026-12-16T19:00:00Z",
        )
        .await?;
    assert!(
        w.engine
            .claim_start(stop, at("2026-12-17T08:00:00Z"))
            .await?
    );
    assert!(
        !w.engine
            .claim_start(stop, at("2026-12-17T08:00:00Z"))
            .await?
    );
    assert_eq!(w.engine.run_due(at("2026-12-17T08:00:00Z"), None).await?, 0);
    assert_eq!(w.engine.run_due(at("2026-12-17T08:04:59Z"), None).await?, 0);
    assert!(w.fake.seen().is_empty());
    // The claimer died: five minutes on, the step job takes it.
    assert_eq!(w.engine.run_due(at("2026-12-17T08:05:00Z"), None).await?, 1);
    assert_eq!(w.action_state(stop).await?.0, "Ended");
    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0ddddddddddddddd1")
            .map(String::as_str),
        Some("running")
    );
    Ok(())
}

/// The server's registry runs this crate's executors for the two jobs, not the stubs that
/// wrote over every schedule's last run.
#[tokio::test]
async fn the_server_runs_the_savings_jobs_with_these_executors() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool.clone()).await?;
    let schedule = w.schedule(false, Some(json!({"runningNow": true}))).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        service_of(&pool),
        Arc::new(LocalCacheBackend::new(64)),
    );
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, &deps);
    for job in [
        "CloudSavings:RunOffHoursSchedules",
        "CloudSavings:StepActions",
    ] {
        let spec = find_job_spec(job, false).ok_or("the catalog has the job")?;
        let ctx = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
        let ran = registry
            .resolve(spec)
            .execute(spec, &ctx)
            .await
            .map_err(|e| format!("{job}: {e:?}"))?;
        assert_eq!(ran.records_processed, 0, "{job}");
    }
    assert_eq!(w.summary_of(schedule).await?, json!({"runningNow": true}));
    Ok(())
}

/// REGRESSION (#21769): After a resize stops a running instance:
/// 1. Transient capacity failures keep waiting and succeed once capacity returns;
/// 2. Exhausted capacity retries roll back to the previous type and restart the instance;
/// 3. If the resize (or undo of a resize) cannot restart the machine (e.g. connection turned off
///    after stop), `failureMessage` states the machine is still stopped and emails the approver
///    and owners.
#[tokio::test]
async fn resize_retries_after_stop_rolls_back_on_no_capacity_and_emails_when_left_stopped(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    w.grant_resizes(connection).await?;
    let instance = |id: &str| {
        json!({"provider": "aws", "type": "Instance", "id": id, "location": "us-east-1",
               "account": AWS_ACCOUNT})
    };

    // 1. Transient InsufficientInstanceCapacity retries after stop and succeeds next minute.
    let id1 = "i-0eeeeeeeeeeeeeee1";
    let res1 = w
        .resource(
            "retry-api",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            id1,
            json!({"env": "dev"}),
        )
        .await?;
    w.fake.ec2.lock().insert(id1.into(), "running".into());
    w.fake
        .ec2_types
        .lock()
        .insert(id1.into(), "m5.2xlarge".into());
    let change1 = w
        .approved(
            &Change {
                account,
                connection,
                resource: res1,
                provider: "aws",
                kind: "ResizeInstance",
                resource_id: id1,
                to: Some("m5.xlarge"),
                final_snapshot: false,
                undo: "Undoable",
                target: instance(id1),
            },
            "2026-12-16T10:00:00Z",
        )
        .await?;
    w.engine.run_due(at("2026-12-16T10:00:00Z"), None).await?;
    *w.fake.start_refused_for_type.lock() = Some((
        "m5.xlarge".into(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "InsufficientInstanceCapacity",
        "Insufficient capacity for m5.xlarge.",
    ));
    w.engine.run_due(at("2026-12-16T10:01:00Z"), None).await?;
    let row1_waiting = w.change_row(change1).await?;
    assert_eq!(row1_waiting["status"], "Applying", "{row1_waiting}");
    assert_eq!(row1_waiting["progress"]["step"], "start-again");
    assert!(w.outbox.0.lock().is_empty());

    // Capacity returns one minute later -> finishes Applied and running as m5.xlarge.
    *w.fake.start_refused_for_type.lock() = None;
    w.engine.run_due(at("2026-12-16T10:02:00Z"), None).await?;
    let row1_done = w.change_row(change1).await?;
    assert_eq!(row1_done["status"], "Applied", "{row1_done}");
    assert_eq!(
        w.fake.ec2.lock().get(id1).map(String::as_str),
        Some("running")
    );
    assert_eq!(
        w.fake.ec2_types.lock().get(id1).map(String::as_str),
        Some("m5.xlarge")
    );

    // 2. Exhausted InsufficientInstanceCapacity rolls back to m5.2xlarge and restarts it.
    let id2 = "i-0eeeeeeeeeeeeeee2";
    let res2 = w
        .resource(
            "rollback-api",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            id2,
            json!({"env": "dev"}),
        )
        .await?;
    w.fake.ec2.lock().insert(id2.into(), "running".into());
    w.fake
        .ec2_types
        .lock()
        .insert(id2.into(), "m5.2xlarge".into());
    let change2 = w
        .approved(
            &Change {
                account,
                connection,
                resource: res2,
                provider: "aws",
                kind: "ResizeInstance",
                resource_id: id2,
                to: Some("m5.xlarge"),
                final_snapshot: false,
                undo: "Undoable",
                target: instance(id2),
            },
            "2026-12-16T11:00:00Z",
        )
        .await?;
    w.engine.run_due(at("2026-12-16T11:00:00Z"), None).await?;
    *w.fake.start_refused_for_type.lock() = Some((
        "m5.xlarge".into(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "InsufficientInstanceCapacity",
        "Insufficient capacity for m5.xlarge.",
    ));
    // Fast-forward waits to MAX_WAITS so the next step rolls back.
    sqlx::query(
        r#"UPDATE "CloudSavingsAction"
           SET "progress" = jsonb_set("progress", '{waits}', '60'::jsonb)
           WHERE "_id" = $1"#,
    )
    .bind(change2)
    .execute(&w.pool)
    .await?;
    w.engine.run_due(at("2026-12-16T11:01:00Z"), None).await?;
    *w.fake.start_refused_for_type.lock() = None;
    let row2 = w.change_row(change2).await?;
    assert_eq!(row2["status"], "Failed", "{row2}");
    assert!(
        row2["failureMessage"]
            .as_str()
            .is_some_and(|m| m.contains("left a m5.2xlarge and started again")),
        "{row2}"
    );
    assert_eq!(
        w.fake.ec2.lock().get(id2).map(String::as_str),
        Some("running")
    );
    assert_eq!(
        w.fake.ec2_types.lock().get(id2).map(String::as_str),
        Some("m5.2xlarge")
    );
    assert!(
        w.outbox.0.lock().is_empty(),
        "restarted rollback must not send left-stopped email"
    );

    // 3. Connection turned off after the stop leaves machine off -> failureMessage says still
    //    stopped and emails approver/owners.
    let id3 = "i-0eeeeeeeeeeeeeee3";
    let res3 = w
        .resource(
            "left-off-api",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            id3,
            json!({"env": "dev"}),
        )
        .await?;
    w.fake.ec2.lock().insert(id3.into(), "running".into());
    w.fake
        .ec2_types
        .lock()
        .insert(id3.into(), "m5.2xlarge".into());
    let change3 = w
        .approved(
            &Change {
                account,
                connection,
                resource: res3,
                provider: "aws",
                kind: "ResizeInstance",
                resource_id: id3,
                to: Some("m5.xlarge"),
                final_snapshot: false,
                undo: "Undoable",
                target: instance(id3),
            },
            "2026-12-16T12:00:00Z",
        )
        .await?;
    w.engine.run_due(at("2026-12-16T12:00:00Z"), None).await?;
    sqlx::query(r#"UPDATE "CloudConnection" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(connection)
        .execute(&w.pool)
        .await?;
    w.engine.run_due(at("2026-12-16T12:01:00Z"), None).await?;
    let row3 = w.change_row(change3).await?;
    assert_eq!(row3["status"], "Failed", "{row3}");
    assert!(
        row3["failureMessage"]
            .as_str()
            .is_some_and(|m| m.contains("is still stopped")),
        "failure message must say the machine is still stopped: {row3}"
    );
    {
        let sent = w.outbox.0.lock();
        assert_eq!(sent.len(), 1, "expected 1 left-stopped email: {sent:?}");
        assert!(
            sent[0].subject.contains("left-off-api") && sent[0].subject.contains("still stopped"),
            "{:?}",
            sent[0]
        );
    }

    // 4. Undo of a resize left stopped when connection is disabled after stop also notifies.
    sqlx::query(r#"UPDATE "CloudConnection" SET "isEnabled" = TRUE WHERE "_id" = $1"#)
        .bind(connection)
        .execute(&w.pool)
        .await?;
    w.undo_asked(change1, "2026-12-16T13:00:00Z").await?;
    w.engine.run_due(at("2026-12-16T13:00:00Z"), None).await?;
    assert_eq!(w.change_row(change1).await?["status"], "Undoing");
    sqlx::query(r#"UPDATE "CloudConnection" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(connection)
        .execute(&w.pool)
        .await?;
    w.engine.run_due(at("2026-12-16T13:01:00Z"), None).await?;
    let row1_undo_fail = w.change_row(change1).await?;
    assert_eq!(row1_undo_fail["status"], "Applied", "{row1_undo_fail}");
    assert!(
        row1_undo_fail["failureMessage"]
            .as_str()
            .is_some_and(|m| m.contains("is still stopped")),
        "undo failure message must say the machine is still stopped: {row1_undo_fail}"
    );
    {
        let sent = w.outbox.0.lock();
        assert_eq!(sent.len(), 2, "expected undo left-stopped email: {sent:?}");
        assert!(
            sent[1].subject.contains("retry-api")
                && sent[1].subject.contains("undoing a resize failed"),
            "{:?}",
            sent[1]
        );
    }
    Ok(())
}
