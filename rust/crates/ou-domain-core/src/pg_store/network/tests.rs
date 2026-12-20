use super::*;

#[test]
fn a_resource_type_is_taken_by_its_name_or_its_agents() {
    for (asked, table) in [
        ("kubernetes-cluster", "KubernetesAiAgent"),
        ("host", "Host"),
        (" AwsAccount ", "AwsAccount"),
        ("docker_swarm", "DockerSwarmCluster"),
        ("xen-orchestra", "XcpNgPool"),
    ] {
        let named = AgentTable::of(asked).map(|agents| match agents {
            AgentTable::Kubernetes => "KubernetesAiAgent",
            AgentTable::Resource(name) => name,
        });
        assert_eq!(named, Some(table), "{asked}");
    }
    assert!(AgentTable::of("mainframe").is_none());
}

#[test]
fn a_new_stream_key_keeps_the_ones_it_replaces_working_for_a_day() {
    let now = DateTime::from_timestamp_millis(1_767_225_600_000).unwrap_or_default();
    let old = "a".repeat(64);
    let older = "b".repeat(64);
    let oldest = "c".repeat(64);
    let hashes = json!({
        "current": { "hash": old, "createdAt": "2025-12-30T00:00:00.000Z" },
        "previous": [
            { "hash": older, "expiresAt": "2026-01-01T12:00:00.000Z" },
            { "hash": oldest, "expiresAt": "2025-12-31T00:00:00.000Z" },
            { "hash": "not a hash", "expiresAt": "2026-01-01T12:00:00.000Z" },
            { "hash": "d".repeat(64), "expiresAt": "not a time" },
        ],
        "pushServiceAccount": "push@example.iam.gserviceaccount.com",
    });
    let new = "e".repeat(64);
    assert_eq!(
        rotated_stream_keys(Some(&hashes), &new, now),
        json!({
            "current": { "hash": new, "createdAt": "2026-01-01T00:00:00.000Z" },
            "previous": [
                { "hash": old, "expiresAt": "2026-01-02T00:00:00.000Z" },
                { "hash": older, "expiresAt": "2026-01-01T12:00:00.000Z" },
            ],
            "pushServiceAccount": "push@example.iam.gserviceaccount.com",
        })
    );
    assert_eq!(
        rotated_stream_keys(None, &new, now),
        json!({ "current": { "hash": new, "createdAt": "2026-01-01T00:00:00.000Z" } })
    );
}
