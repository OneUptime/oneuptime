//! What a probe reads of the alarms and the configuration issues of a vCenter, from answers in the
//! form a vCenter gives them, and what it sends of them (#21623).

use super::inventory::{
    collect_vmware_inventory, VMwareInventoryCollectorOptions, VMwareInventorySnapshot,
};
use super::otlp::build_vmware_otlp;
use super::problems::{
    collect_problems, AlarmNames, VMwareProblem, VMwareProblemSeverity, VMwareProblemType,
    MAX_PROBLEM_NAME_CHARS,
};
use super::soap::VSphereSoapClient;
use super::tls::{
    VSphereHttpRequest, VSphereHttpResponse, VSphereTransport, VSphereTransportError,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use VMwareProblemSeverity::{Critical, Warning};
use VMwareProblemType::{Alarm, ConfigurationIssue};

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// What the vCenter answers when it is asked what is wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    /// It says it.
    Tells,
    /// The account may not read it.
    HidesIt,
    /// The call fails.
    Fails,
}

/// A vCenter with one datacenter: a cluster of three hosts, two machines and a template on them,
/// and a datastore.
#[derive(Debug)]
struct VCenter {
    alarms: Asked,
    names: Asked,
    issues: Asked,
    asked: Mutex<Vec<String>>,
}

impl VCenter {
    fn new(alarms: Asked, names: Asked, issues: Asked) -> Arc<Self> {
        Arc::new(Self {
            alarms,
            names,
            issues,
            asked: Mutex::new(Vec::new()),
        })
    }

    /// The questions that named `property`.
    fn asked_for(&self, property: &str) -> Vec<String> {
        let path = format!("<pathSet>{property}</pathSet>");
        let asked = self.asked.lock();
        asked
            .iter()
            .filter(|body| body.contains(&path))
            .cloned()
            .collect()
    }

    async fn client(self: &Arc<Self>) -> Result<VSphereSoapClient, super::soap::VSphereSoapError> {
        let mut client = VSphereSoapClient::new(self.clone(), "probe/1".to_string(), None);
        client.retrieve_service_content().await?;
        Ok(client)
    }

    async fn collect(
        self: &Arc<Self>,
    ) -> Result<VMwareInventorySnapshot, super::soap::VSphereSoapError> {
        let mut client = self.client().await?;
        collect_vmware_inventory(
            &mut client,
            VMwareInventoryCollectorOptions {
                collect_vsan: false,
                swap_rate_sample_count: 1,
                collected_at: at("2026-12-29T12:00:00Z").unwrap_or_default(),
            },
        )
        .await
    }

    fn answer(&self, body: &str) -> Result<String, &'static str> {
        let of = |kind: &str| body.contains(&format!("<type>{kind}</type>"));
        let wants = |property: &str| body.contains(&format!("<pathSet>{property}</pathSet>"));
        if of("Alarm") {
            return match self.names {
                Asked::Tells => Ok(alarm_names()),
                Asked::HidesIt => Ok(object("Alarm", "alarm-1", &hidden("info.name"))),
                Asked::Fails => Err("InvalidProperty"),
            };
        }
        if of("ManagedEntity") {
            return match self.issues {
                Asked::Tells => Ok(configuration_issues()),
                Asked::HidesIt => Ok(object("HostSystem", "host-9", &hidden("configIssue"))),
                Asked::Fails => Err("ManagedObjectNotFound"),
            };
        }
        if of("Datacenter") && wants("triggeredAlarmState") {
            return match self.alarms {
                Asked::Tells => Ok(triggered_alarms()),
                Asked::HidesIt => Ok(object(
                    "Datacenter",
                    "datacenter-2",
                    &hidden("triggeredAlarmState"),
                )),
                Asked::Fails => Err("RuntimeFault"),
            };
        }
        Ok(inventory(&of))
    }
}

#[async_trait]
impl VSphereTransport for VCenter {
    async fn send(
        &self,
        request: VSphereHttpRequest,
    ) -> Result<VSphereHttpResponse, VSphereTransportError> {
        let body = request.body.unwrap_or_default();
        self.asked.lock().push(body.clone());
        let answered = if body.contains("<RetrieveServiceContent") {
            Ok(r#"<RetrieveServiceContentResponse xmlns="urn:vim25"><returnval><rootFolder type="Folder">group-d1</rootFolder><propertyCollector type="PropertyCollector">propertyCollector</propertyCollector><viewManager type="ViewManager">ViewManager</viewManager><about><name>VMware vCenter Server</name><version>8.0.3</version><apiType>VirtualCenter</apiType></about><sessionManager type="SessionManager">SessionManager</sessionManager></returnval></RetrieveServiceContentResponse>"#.to_string())
        } else if body.contains("<CreateContainerView") {
            Ok(r#"<CreateContainerViewResponse xmlns="urn:vim25"><returnval type="ContainerView">session[52]view-1</returnval></CreateContainerViewResponse>"#.to_string())
        } else if body.contains("<DestroyView") {
            Ok(r#"<DestroyViewResponse xmlns="urn:vim25"></DestroyViewResponse>"#.to_string())
        } else {
            self.answer(&body).map(|objects| {
                format!(
                    r#"<RetrievePropertiesExResponse xmlns="urn:vim25"><returnval>{objects}</returnval></RetrievePropertiesExResponse>"#
                )
            })
        };
        let (status, answer) = match answered {
            Ok(answer) => (200, answer),
            Err(fault) => (
                500,
                format!(
                    r#"<soapenv:Fault><faultcode>ServerFaultCode</faultcode><faultstring>vCenter would not say.</faultstring><detail><{fault}Fault xmlns="urn:vim25" xsi:type="{fault}"></{fault}Fault></detail></soapenv:Fault>"#
                ),
            ),
        };
        Ok(VSphereHttpResponse {
            status,
            headers: BTreeMap::new(),
            body: format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<soapenv:Envelope xmlns:soapenc="http://schemas.xmlsoap.org/soap/encoding/"
 xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/"
 xmlns:xsd="http://www.w3.org/2001/XMLSchema"
 xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<soapenv:Body>
{answer}
</soapenv:Body>
</soapenv:Envelope>"#
            ),
        })
    }
}

fn at(time: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(time)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

fn object(kind: &str, reference: &str, properties: &str) -> String {
    format!(r#"<objects><obj type="{kind}">{reference}</obj>{properties}</objects>"#)
}

fn text(name: &str, value: &str) -> String {
    format!(r#"<propSet><name>{name}</name><val xsi:type="xsd:string">{value}</val></propSet>"#)
}

fn status(name: &str, value: &str) -> String {
    format!(
        r#"<propSet><name>{name}</name><val xsi:type="ManagedEntityStatus">{value}</val></propSet>"#
    )
}

fn reference(name: &str, kind: &str, value: &str) -> String {
    format!(
        r#"<propSet><name>{name}</name><val type="{kind}" xsi:type="ManagedObjectReference">{value}</val></propSet>"#
    )
}

fn hidden(path: &str) -> String {
    format!(
        r#"<missingSet><path>{path}</path><fault><fault xsi:type="NoPermission"><object type="Folder">group-d1</object><privilegeId>System.View</privilegeId></fault><localizedMessage></localizedMessage></fault></missingSet>"#
    )
}

/// The objects of the inventory.
fn inventory(of: &dyn Fn(&str) -> bool) -> String {
    let host = |value: &str, name: &str, overall: &str, machines: &str| {
        let machines = format!(
            r#"<propSet><name>vm</name><val xsi:type="ArrayOfManagedObjectReference">{machines}</val></propSet>"#
        );
        let properties = [
            text("name", name),
            text("runtime.powerState", "poweredOn"),
            text("summary.hardware.cpuMhz", "2600"),
            text("summary.hardware.numCpuCores", "32"),
            status("summary.overallStatus", overall),
            reference("parent", "ClusterComputeResource", "domain-c7"),
            machines,
        ];
        object("HostSystem", value, &properties.concat())
    };
    let machine = |value: &str, name: &str, overall: &str, template: &str| {
        let properties = [
            text("name", name),
            text("config.instanceUuid", &format!("uuid-of-{value}")),
            text("config.template", template),
            text("runtime.powerState", "poweredOff"),
            text("summary.storage.committed", "1000"),
            status("summary.overallStatus", overall),
            reference("summary.runtime.host", "HostSystem", "host-9"),
            reference("resourcePool", "ResourcePool", "resgroup-8"),
        ];
        object("VirtualMachine", value, &properties.concat())
    };
    let vm = |value: &str| {
        format!(
            r#"<ManagedObjectReference type="VirtualMachine" xsi:type="ManagedObjectReference">{value}</ManagedObjectReference>"#
        )
    };
    if of("Folder") {
        let folder = [
            text("name", "host"),
            reference("parent", "Datacenter", "datacenter-2"),
        ];
        return object("Folder", "group-h4", &folder.concat());
    }
    if of("Datacenter") {
        let datacenter = [
            text("name", "FRA"),
            reference("parent", "Folder", "group-d1"),
        ];
        return object("Datacenter", "datacenter-2", &datacenter.concat());
    }
    if of("ComputeResource") {
        let cluster = [
            text("name", "Production"),
            reference("parent", "Folder", "group-h4"),
            r#"<propSet><name>summary</name><val xsi:type="ClusterComputeResourceSummary"><totalCpu>249600</totalCpu><numHosts>3</numHosts><numEffectiveHosts>3</numEffectiveHosts><overallStatus>yellow</overallStatus></val></propSet>"#.to_string(),
        ];
        return object("ClusterComputeResource", "domain-c7", &cluster.concat());
    }
    if of("ResourcePool") {
        let pool = [
            text("name", "Resources"),
            reference("parent", "ClusterComputeResource", "domain-c7"),
            reference("owner", "ClusterComputeResource", "domain-c7"),
        ];
        return object("ResourcePool", "resgroup-8", &pool.concat());
    }
    if of("HostSystem") {
        let machines = [vm("vm-42"), vm("vm-43"), vm("vm-44")].concat();
        return [
            host("host-9", "esx01", "red", &machines),
            host("host-10", "esx02", "green", ""),
            host("host-12", "esx03", "yellow", ""),
        ]
        .concat();
    }
    if of("VirtualMachine") {
        return [
            machine("vm-42", "web", "red", "false"),
            machine("vm-43", "golden image", "red", "true"),
            machine("vm-44", "db", "green", "false"),
        ]
        .concat();
    }
    if of("Datastore") {
        let datastore = [text("name", "ssd-1"), status("overallStatus", "yellow")];
        return object("Datastore", "datastore-11", &datastore.concat());
    }
    String::new()
}

/// `Datacenter.triggeredAlarmState`: of everything in it.
fn triggered_alarms() -> String {
    let state = |alarm: &str, kind: &str, entity: &str, overall: &str, more: &str| {
        format!(
            r#"<AlarmState xsi:type="AlarmState"><key>{alarm}.{entity}</key><entity type="{kind}">{entity}</entity><alarm type="Alarm">{alarm}</alarm><overallStatus>{overall}</overallStatus><time>2026-12-29T08:15:00.123456Z</time>{more}</AlarmState>"#
        )
    };
    let open = "<acknowledged>false</acknowledged><eventKey>90211</eventKey>";
    let acknowledged = r"<acknowledged>true</acknowledged><acknowledgedByUser>VSPHERE.LOCAL\Administrator</acknowledgedByUser><acknowledgedTime>2026-12-29T09:00:00Z</acknowledgedTime><eventKey>90212</eventKey>";
    let disabled = "<acknowledged>false</acknowledged><disabled>true</disabled>";
    let states = [
        state("alarm-1", "HostSystem", "host-9", "red", open),
        state("alarm-162", "HostSystem", "host-9", "yellow", acknowledged),
        state("alarm-99", "HostSystem", "host-9", "red", open),
        state("alarm-61", "VirtualMachine", "vm-42", "red", open),
        state("alarm-8", "Datastore", "datastore-11", "yellow", open),
        state(
            "alarm-46",
            "ClusterComputeResource",
            "domain-c7",
            "yellow",
            open,
        ),
        // None of these is one: green, switched off for this host, on a template, and on what has
        // no page of its own.
        state("alarm-1", "HostSystem", "host-10", "green", open),
        state("alarm-3", "HostSystem", "host-10", "red", disabled),
        state("alarm-61", "VirtualMachine", "vm-43", "red", open),
        state(
            "alarm-58",
            "VmwareDistributedVirtualSwitch",
            "dvs-30",
            "red",
            open,
        ),
        state("alarm-27", "Datacenter", "datacenter-2", "red", open),
    ];
    let property = format!(
        r#"<propSet><name>triggeredAlarmState</name><val xsi:type="ArrayOfAlarmState">{}</val></propSet>"#,
        states.concat()
    );
    object("Datacenter", "datacenter-2", &property)
}

/// `Alarm.info` of the alarms that are triggered; the account may not read one of them.
fn alarm_names() -> String {
    let alarm = |reference: &str, name: &str, system_name: &str| {
        let mut properties = text("info.name", name);
        if !system_name.is_empty() {
            properties.push_str(&text("info.systemName", system_name));
        }
        object("Alarm", reference, &properties)
    };
    [
        alarm(
            "alarm-1",
            "Host connection and power state",
            "alarm.HostConnectionStateAlarm",
        ),
        alarm("alarm-162", "Backup network &amp; storage latency", ""),
        alarm(
            "alarm-61",
            "Virtual machine Consolidation Needed status",
            "alarm.VmDiskConsolidationNeededAlarm",
        ),
        alarm(
            "alarm-8",
            "Datastore usage on disk",
            "alarm.DatastoreDiskUsageAlarm",
        ),
        alarm(
            "alarm-46",
            "Insufficient vSphere HA failover resources",
            "alarm.HAinsufficientFailoverResources",
        ),
        object("Alarm", "alarm-99", &hidden("info.name")),
    ]
    .concat()
}

/// `configStatus` and `configIssue` of the objects vCenter marks red or yellow.
fn configuration_issues() -> String {
    let issue = |event: &str, created: &str, message: &str, more: &str| {
        let message = if message.is_empty() {
            String::new()
        } else {
            format!("<fullFormattedMessage>{message}</fullFormattedMessage>")
        };
        format!(
            r#"<Event xsi:type="{event}"><key>0</key><chainId>0</chainId><createdTime>{created}</createdTime><userName></userName>{message}{more}</Event>"#
        )
    };
    let issues = |issues: &[String]| {
        format!(
            r#"<propSet><name>configIssue</name><val xsi:type="ArrayOfEvent">{}</val></propSet>"#,
            issues.concat()
        )
    };
    let ssh = |created: &str| {
        let message = "SSH for the host has been enabled";
        issue("RemoteTSMEnabledEvent", created, message, "")
    };
    let agent = issue(
        "EventEx",
        "2026-12-28T22:10:00Z",
        "",
        "<eventTypeId>com.vmware.vc.HA.HostAgentErrorEvent</eventTypeId>",
    );
    let logs = issue(
        "EventEx",
        "2026-12-01T00:00:00Z",
        "System logs on host esx03 are stored on\n   non-persistent storage.",
        "<eventTypeId>esx.problem.syslog.nonpersistent</eventTypeId><severity>warning</severity>",
    );
    let long = issue(
        "EventEx",
        "2026-12-02T00:00:00Z",
        &"x".repeat(MAX_PROBLEM_NAME_CHARS + 100),
        "<eventTypeId>com.example.long</eventTypeId>",
    );
    [
        object(
            "HostSystem",
            "host-9",
            &[
                status("configStatus", "red"),
                issues(&[ssh("2026-12-20T10:00:00Z"), agent]),
            ]
            .concat(),
        ),
        object(
            "HostSystem",
            "host-12",
            &[
                status("configStatus", "yellow"),
                issues(&[
                    ssh("2026-12-22T10:00:00Z"),
                    ssh("2026-12-21T10:00:00Z"),
                    logs,
                    long,
                ]),
            ]
            .concat(),
        ),
        // Alarms are all that is wrong with these.
        object("VirtualMachine", "vm-42", &status("configStatus", "green")),
        object(
            "ClusterComputeResource",
            "domain-c7",
            &[status("configStatus", "green"), issues(&[])].concat(),
        ),
        object("Datastore", "datastore-11", &status("configStatus", "gray")),
    ]
    .concat()
}

fn alarm(
    severity: VMwareProblemSeverity,
    name: &str,
    system_name: Option<&str>,
    is_acknowledged: bool,
) -> VMwareProblem {
    VMwareProblem {
        problem_type: Alarm,
        severity,
        name: name.to_string(),
        system_name: system_name.map(ToString::to_string),
        started_at: at("2026-12-29T08:15:00.123456Z"),
        is_acknowledged,
    }
}

fn issue(severity: VMwareProblemSeverity, name: &str, since: &str) -> VMwareProblem {
    VMwareProblem {
        problem_type: ConfigurationIssue,
        severity,
        name: name.to_string(),
        system_name: None,
        started_at: at(since),
        is_acknowledged: false,
    }
}

/// Each problem is on the object it is of, by its name and since when, and no question is asked
/// for an object vCenter calls well.
#[tokio::test]
async fn alarms_and_configuration_issues_are_read_onto_their_objects() -> TestResult {
    let vcenter = VCenter::new(Asked::Tells, Asked::Tells, Asked::Tells);
    let snapshot = vcenter.collect().await?;

    let expected = BTreeMap::from([
        (
            "host-9".to_string(),
            vec![
                alarm(
                    Critical,
                    "Host connection and power state",
                    Some("alarm.HostConnectionStateAlarm"),
                    false,
                ),
                alarm(Warning, "Backup network & storage latency", None, true),
                // The account may not read its name.
                alarm(Critical, "alarm-99", None, false),
                // Beside a worse one, SSH stays the warning it is.
                issue(
                    Warning,
                    "SSH for the host has been enabled",
                    "2026-12-20T10:00:00Z",
                ),
                issue(
                    Critical,
                    "com.vmware.vc.HA.HostAgentErrorEvent",
                    "2026-12-28T22:10:00Z",
                ),
            ],
        ),
        (
            "host-12".to_string(),
            vec![
                // Told once, since the first time.
                issue(
                    Warning,
                    "SSH for the host has been enabled",
                    "2026-12-21T10:00:00Z",
                ),
                issue(
                    Warning,
                    "System logs on host esx03 are stored on non-persistent storage",
                    "2026-12-01T00:00:00Z",
                ),
                issue(
                    Warning,
                    &"x".repeat(MAX_PROBLEM_NAME_CHARS),
                    "2026-12-02T00:00:00Z",
                ),
            ],
        ),
        (
            "vm-42".to_string(),
            vec![alarm(
                Critical,
                "Virtual machine Consolidation Needed status",
                Some("alarm.VmDiskConsolidationNeededAlarm"),
                false,
            )],
        ),
        (
            "domain-c7".to_string(),
            vec![alarm(
                Warning,
                "Insufficient vSphere HA failover resources",
                Some("alarm.HAinsufficientFailoverResources"),
                false,
            )],
        ),
        (
            "datastore-11".to_string(),
            vec![alarm(
                Warning,
                "Datastore usage on disk",
                Some("alarm.DatastoreDiskUsageAlarm"),
                false,
            )],
        ),
    ]);
    assert_eq!(snapshot.datacenters[0].problems, Some(expected));

    // One question each: for the alarms, for the names of those on something that has a page, and
    // for the configuration issues of what is red or yellow.
    assert_eq!(vcenter.asked_for("triggeredAlarmState").len(), 1);
    let names = vcenter.asked_for("info.name");
    assert_eq!(names.len(), 1);
    let named = |alarm: &str| names[0].contains(&format!(r#"<obj type="Alarm">{alarm}</obj>"#));
    assert!([
        "alarm-1",
        "alarm-162",
        "alarm-99",
        "alarm-61",
        "alarm-8",
        "alarm-46"
    ]
    .into_iter()
    .all(named));
    assert!(!["alarm-3", "alarm-58", "alarm-27"].into_iter().any(named));
    let issues = vcenter.asked_for("configIssue");
    assert_eq!(issues.len(), 1);
    let looked_at = |value: &str| issues[0].contains(&format!(">{value}</obj>"));
    assert!(["host-9", "host-12", "vm-42", "domain-c7", "datastore-11"]
        .into_iter()
        .all(looked_at));
    assert!(!["host-10", "vm-43", "vm-44"].into_iter().any(looked_at));
    assert_eq!(
        snapshot
            .warnings
            .iter()
            .filter(|warning| warning.contains("alarm"))
            .collect::<Vec<_>>(),
        ["The names of some triggered alarms could not be read, so OneUptime shows their IDs. Give the vCenter account the Read-Only role on the top-level vCenter Server object, with Propagate to children."]
    );
    Ok(())
}

/// Datacenters share their alarms: what one is called is asked once in a collection.
#[tokio::test]
async fn an_alarm_is_asked_for_its_name_once() -> TestResult {
    let vcenter = VCenter::new(Asked::Tells, Asked::Tells, Asked::Tells);
    let snapshot = vcenter.collect().await?;
    let mut client = vcenter.client().await?;
    let mut names = AlarmNames::default();
    let mut warnings = Vec::new();
    vcenter.asked.lock().clear();
    for datacenter in ["FRA", "MUC"] {
        let mut dc = snapshot.datacenters[0].clone();
        dc.name = datacenter.to_string();
        dc.problems = None;
        collect_problems(&mut client, &mut dc, &mut names, &mut warnings).await;
        assert_eq!(dc.problems, snapshot.datacenters[0].problems);
    }
    assert_eq!(vcenter.asked_for("triggeredAlarmState").len(), 2);
    assert_eq!(vcenter.asked_for("info.name").len(), 1);
    Ok(())
}

/// What cannot be read is a warning, and the rest of the collection stands. Without the alarms
/// nothing is told of any object, so that nobody reads "nothing is wrong".
#[tokio::test]
async fn what_cannot_be_read_is_a_warning() -> TestResult {
    for (alarms, reason) in [
        (Asked::HidesIt, "NoPermission"),
        (Asked::Fails, "RuntimeFault"),
    ] {
        let snapshot = VCenter::new(alarms, Asked::Tells, Asked::Tells)
            .collect()
            .await?;
        assert_eq!(snapshot.datacenters[0].hosts.len(), 3);
        assert_eq!(snapshot.datacenters[0].problems, None);
        assert_eq!(snapshot.warnings.len(), 1, "{:?}", snapshot.warnings);
        assert!(snapshot.warnings[0].starts_with("The alarms triggered in datacenter FRA"));
        assert!(
            snapshot.warnings[0].contains(reason),
            "{:?}",
            snapshot.warnings
        );
        let sent = serde_json::to_string(&build_vmware_otlp(&snapshot, "19.1.0").resource_metrics)?;
        assert!(sent.contains("vcenter.host.cpu.usage"));
        assert!(!sent.contains("alarm.count") && !sent.contains(".problem"));
    }

    // Without the configuration issues the alarms are there.
    for issues in [Asked::HidesIt, Asked::Fails] {
        let snapshot = VCenter::new(Asked::Tells, Asked::Tells, issues)
            .collect()
            .await?;
        let problems = snapshot.datacenters[0].problems.as_ref();
        let of = |value: &str| {
            problems
                .and_then(|problems| problems.get(value))
                .map(Vec::len)
        };
        assert_eq!(of("host-9"), Some(3));
        assert_eq!(of("host-12"), None);
        let is_told = snapshot
            .warnings
            .iter()
            .any(|warning| warning.starts_with("The configuration issues in datacenter FRA"));
        assert_eq!(is_told, issues == Asked::Fails);
    }

    // Without the names each alarm goes by its ID.
    for names in [Asked::HidesIt, Asked::Fails] {
        let snapshot = VCenter::new(Asked::Tells, names, Asked::Tells)
            .collect()
            .await?;
        let problems = snapshot.datacenters[0].problems.as_ref();
        let machine = problems.and_then(|problems| problems.get("vm-42"));
        assert_eq!(
            machine,
            Some(&vec![alarm(Critical, "alarm-61", None, false)])
        );
        let told: Vec<&String> = snapshot
            .warnings
            .iter()
            .filter(|warning| warning.contains("could not be read, so OneUptime shows their IDs"))
            .collect();
        assert_eq!(told.len(), 1, "{:?}", snapshot.warnings);
    }
    Ok(())
}

/// The points of `metric` sent for the resource that is `name`.
fn points(sent: &[Value], name: (&str, &str), metric: &str) -> Vec<Value> {
    let is = json!({ "key": name.0, "value": { "stringValue": name.1 } });
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    sent.iter()
        .filter(|resource| {
            // The object a resource is of is the last it names.
            let attributes = list(&resource["resource"]["attributes"]);
            attributes.last() == Some(&is)
        })
        .flat_map(|resource| list(&resource["scopeMetrics"][0]["metrics"]))
        .filter(|sent| sent["name"] == metric)
        .flat_map(|sent| {
            list(&sent["sum"]["dataPoints"])
                .into_iter()
                .chain(list(&sent["gauge"]["dataPoints"]))
        })
        .collect()
}

/// A point's value and its attributes, by their names.
fn said(point: &Value) -> Value {
    let attributes: serde_json::Map<String, Value> = point["attributes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|attribute| {
            let value = attribute["value"].as_object()?.values().next()?;
            Some((attribute["key"].as_str()?.to_string(), value.clone()))
        })
        .collect();
    json!([point["asInt"], attributes])
}

/// A host and a datastore say how many alarms they have, as the receiver counts them, "none" too;
/// each problem is a point with its name; and what has none, and is not counted, says nothing.
#[tokio::test]
async fn each_object_sends_how_many_alarms_it_has_and_which() -> TestResult {
    let snapshot = VCenter::new(Asked::Tells, Asked::Tells, Asked::Tells)
        .collect()
        .await?;
    let sent = build_vmware_otlp(&snapshot, "19.1.0").resource_metrics;
    let counts = |name: (&str, &str), metric: &str| -> Vec<Value> {
        points(&sent, name, metric).iter().map(said).collect()
    };
    let of = |red: &str, yellow: &str| {
        vec![
            json!([red, { "vcenter.alarm.state": "red" }]),
            json!([yellow, { "vcenter.alarm.state": "yellow" }]),
        ]
    };
    let host = |name| ("vcenter.host.name", name);
    assert_eq!(
        counts(host("esx01"), "vcenter.host.alarm.count"),
        of("2", "1")
    );
    assert_eq!(
        counts(host("esx02"), "vcenter.host.alarm.count"),
        of("0", "0")
    );
    assert_eq!(
        counts(host("esx03"), "vcenter.host.alarm.count"),
        of("0", "0")
    );
    let datastore = ("vcenter.datastore.name", "ssd-1");
    assert_eq!(
        counts(datastore, "vcenter.datastore.alarm.count"),
        of("0", "1")
    );

    let named = counts(host("esx01"), "vcenter.host.problem");
    assert_eq!(named.len(), 5);
    assert_eq!(
        named[0],
        json!(["1", {
            "vcenter.problem.type": "alarm",
            "vcenter.problem.severity": "critical",
            "vcenter.problem.name": "Host connection and power state",
            "vcenter.problem.system_name": "alarm.HostConnectionStateAlarm",
            "vcenter.problem.started_at": "2026-12-29T08:15:00Z",
            "vcenter.problem.acknowledged": false,
        }])
    );
    // A configuration issue is not acknowledged, and has no name of the system's.
    assert_eq!(
        named[3],
        json!(["1", {
            "vcenter.problem.type": "configuration-issue",
            "vcenter.problem.severity": "warning",
            "vcenter.problem.name": "SSH for the host has been enabled",
            "vcenter.problem.started_at": "2026-12-20T10:00:00Z",
        }])
    );
    assert!(counts(host("esx02"), "vcenter.host.problem").is_empty());
    assert_eq!(counts(host("esx03"), "vcenter.host.problem").len(), 3);
    assert_eq!(counts(datastore, "vcenter.datastore.problem").len(), 1);
    let cluster = ("vcenter.cluster.name", "Production");
    assert_eq!(counts(cluster, "vcenter.cluster.problem").len(), 1);

    // A machine names its host and its pool too: by its own name in the metrics.
    let all = serde_json::to_string(&sent)?;
    assert_eq!(all.matches(r#""name":"vcenter.vm.problem""#).count(), 1);
    assert!(
        !all.contains("vcenter.vm.alarm.count") && !all.contains("vcenter.cluster.alarm.count")
    );
    Ok(())
}
