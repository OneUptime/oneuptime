//! The resources an incident or an alert is linked to: which kinds there are, how a call names
//! them, and what the page and the record's own lists add to it.

use ou_db_pg::find_table;

use super::*;

const HOST: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";

fn linked(kind: &'static LinkableKind, id: &str, name: &str) -> Result<Linked, uuid::Error> {
    Ok(Linked {
        kind,
        id: Uuid::parse_str(id)?,
        name: name.to_string(),
    })
}

/// What was named, by kind and ID.
fn told(named: &[Named]) -> Vec<(&'static str, String)> {
    named
        .iter()
        .map(|resource| (resource.kind.name, resource.id.to_string()))
        .collect()
}

#[test]
fn incidents_and_alerts_have_a_list_of_every_kind() -> Result<(), String> {
    for kind in &KINDS {
        let table = find_table(kind.name).ok_or_else(|| format!("no table {}", kind.name))?;
        for column in ["name", "isArchived"] {
            assert!(
                table.columns().iter().any(|known| known.name == column),
                "{} has no {column}",
                kind.name
            );
        }
        for subject in [Subject::Incident, Subject::Alert] {
            let record = subject.info().table;
            let relations = find_table(record).ok_or("no such record")?.relations();
            assert!(
                relations.iter().any(|relation| {
                    relation.property_name == kind.relation
                        && relation.target_table == kind.name
                        && relation.relation_type == "many-to-many"
                }),
                "{record} has no list {} of {}",
                kind.relation,
                kind.name
            );
        }
    }
    Ok(())
}

#[test]
fn a_kind_is_known_however_a_model_spells_it() {
    for (written, name) in [
        ("Host", Some("Host")),
        (" host ", Some("Host")),
        ("kubernetes cluster", Some("KubernetesCluster")),
        ("docker-swarm_cluster", Some("DockerSwarmCluster")),
        ("TelemetryService", Some("Service")),
        ("vmware vcenter", Some("VMwareVCenter")),
        ("Monitor", None),
        ("Hosts", None),
        ("", None),
    ] {
        let kind = spelled(Some(&json!(written))).and_then(|spelled| kind_spelled(&spelled));
        assert_eq!(kind.map(|kind| kind.name), name, "{written:?}");
    }
    assert_eq!(spelled(Some(&json!(1))), None);
    assert_eq!(spelled(None), None);
}

/// A monitor linked to an incident somebody declared stops its checks: a person links one, on
/// the record's page.
#[test]
fn a_monitor_is_not_linked_and_the_model_is_told_who_can() {
    let named = json!([
        { "resourceType": "Monitor", "resourceId": HOST },
        { "resourceType": "Host", "resourceId": HOST },
        { "resourceType": "monitor", "resourceId": OTHER },
    ]);
    let (resources, problems) = read_argument(Some(&named)).unwrap_or_default();
    assert_eq!(told(&resources), [("Host", HOST.to_string())]);
    assert_eq!(problems, ["OneUptime AI links no monitors: a monitor that is linked to an incident somebody declared is not checked again until that incident is resolved, so linking one is the person's own choice. They can link it in OneUptime, on the page of the incident or alert, under Affected Resources."]);
}

#[test]
fn what_a_call_names_is_read_and_the_rest_is_said() {
    assert_eq!(read_argument(None), None);
    assert_eq!(read_argument(Some(&Value::Null)), None);
    // An empty list links nothing, the page's resource neither.
    assert_eq!(
        read_argument(Some(&json!([]))),
        Some((Vec::new(), Vec::new()))
    );
    assert_eq!(
        read_argument(Some(&json!("Host"))),
        Some((
            Vec::new(),
            vec!["affectedResources must be a list of { resourceType, resourceId }.".to_string()]
        ))
    );

    let named = json!([
        { "resourceType": "host", "resourceId": HOST },
        { "resourceType": "Host", "resourceId": format!(" {HOST} ") },
        { "resourceType": "Service", "resourceId": HOST },
        HOST,
        { "resourceType": "Router", "resourceId": HOST },
        { "resourceId": HOST },
        { "resourceType": "KubernetesCluster", "resourceId": "production" },
    ]);
    let (resources, problems) = read_argument(Some(&named)).unwrap_or_default();
    assert_eq!(
        told(&resources),
        [("Host", HOST.to_string()), ("Service", HOST.to_string())]
    );
    let kinds = "Use one of: Host, NetworkDevice, KubernetesCluster, DockerHost, PodmanHost, ProxmoxCluster, OpenStackCloud, VMwareVCenter, XcpNgPool, CephCluster, StorageArray, DockerSwarmCluster, IoTFleet, DatabaseServer, CloudResource, Service.";
    assert_eq!(
        problems,
        [
            "An entry of affectedResources is not a { resourceType, resourceId } object."
                .to_string(),
            format!("resourceType \"Router\" cannot be linked. {kinds}"),
            format!("resourceType null cannot be linked. {kinds}"),
            "resourceId of a Kubernetes cluster must be its OneUptime ID (a UUID).".to_string(),
        ]
    );
}

#[test]
fn a_call_links_ten_at_most_and_says_how_many_it_left_out() {
    let named: Vec<Value> = (0..12)
        .map(|_| json!({ "resourceType": "Host", "resourceId": Uuid::new_v4().to_string() }))
        .collect();
    let (resources, problems) = read_argument(Some(&json!(named))).unwrap_or_default();
    assert_eq!(resources.len(), 10);
    assert_eq!(
        problems,
        ["Only 10 resources are linked at once; 2 more were left out."]
    );
}

#[test]
fn the_page_of_a_resource_stands_for_it() {
    let page = |kind: &str, resource_type: Option<&str>, entity_id: Option<&str>| PageContext {
        kind: kind.to_string(),
        entity_id: entity_id.map(str::to_string),
        entity_title: None,
        resource_type: resource_type.map(str::to_string),
        subresource: None,
        page: None,
    };
    for (page, name) in [
        (page("Resource", Some("Host"), Some(HOST)), Some("Host")),
        (page("TelemetryService", None, Some(HOST)), Some("Service")),
        // The list of hosts, a page of something no record is linked to, and other pages.
        (page("Resource", Some("Host"), None), None),
        (page("Resource", Some("Monitor"), Some(HOST)), None),
        (page("Resource", None, Some(HOST)), None),
        (page("Incident", None, Some(HOST)), None),
        (page("Trace", None, Some("4bf92f3577b34da6")), None),
    ] {
        let resource = resource_of_page(Some(&page));
        assert_eq!(resource.map(|named| named.kind.name), name, "{page:?}");
        assert!(resource.is_none_or(|named| named.id.to_string() == HOST));
    }
    assert_eq!(resource_of_page(None), None);
}

#[test]
fn a_list_is_written_with_what_it_holds_already() -> Result<(), Box<dyn std::error::Error>> {
    let [host, .., service] = &KINDS;
    let added = [
        linked(host, HOST, "test01")?,
        linked(service, HOST, "checkout")?,
    ];
    let held = json!({ "hosts": [{ "_id": OTHER }], "services": [] });
    assert_eq!(
        Value::Object(lists_with(
            &held.as_object().cloned().unwrap_or_default(),
            &added
        )),
        json!({ "hosts": [OTHER, HOST], "services": [HOST] })
    );
    assert_eq!(
        Value::Object(lists_of(&added)),
        json!({ "hosts": [HOST], "services": [HOST] })
    );
    assert_eq!(lists_of(&[]), PgRow::new());
    Ok(())
}

#[test]
fn the_card_says_what_is_linked_and_that_the_rest_is_not() -> Result<(), uuid::Error> {
    let [host, .., service] = &KINDS;
    let linked = vec![
        linked(host, HOST, "test01")?,
        linked(service, HOST, "checkout")?,
    ];
    let lines = |linked: &[Linked], not_linked: &[&str]| -> Vec<String> {
        let to_link = ToLink {
            linked: linked.to_vec(),
            not_linked: not_linked.iter().map(ToString::to_string).collect(),
        };
        lines_for_person("Linked to {{resources}}.", &to_link)
            .iter()
            .map(Sentence::english)
            .collect()
    };
    let named = "Linked to host \"test01\", service \"checkout\".";
    assert!(lines(&[], &[]).is_empty());
    assert_eq!(lines(&linked, &[]), [named]);
    assert_eq!(
        lines(&linked, &["archived"]),
        [
            named,
            "Some of the other resources named will not be linked."
        ]
    );
    assert_eq!(
        lines(&[], &["archived"]),
        ["The resources named will not be linked."]
    );
    assert_eq!(described(&linked), "host \"test01\", service \"checkout\"");
    assert!(has_fixable(&linked));
    assert!(!has_fixable(linked.get(1..).unwrap_or_default()));
    Ok(())
}
