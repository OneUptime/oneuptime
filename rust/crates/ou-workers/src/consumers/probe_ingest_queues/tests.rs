use serde_json::json;

use super::{
    count_pcap_packets, extract_data_security_findings, resolve_agentless_collection_status,
    resolve_data_probe_status, ProbeIngestQueueKind, PROBE_INGEST_RAW_QUEUES,
};

#[test]
fn probe_ingest_raw_queues_has_all_17_entries() {
    assert_eq!(PROBE_INGEST_RAW_QUEUES.len(), 17);
}

#[test]
fn count_pcap_packets_parses_classic_little_endian_pcap() {
    let mut buf = Vec::new();
    // Global header: magic (LE), major=2, minor=4, thiszone=0, sigfigs=0, snaplen=65535, network=1
    buf.extend_from_slice(&0xa1b2_c3d4_u32.to_le_bytes());
    buf.extend_from_slice(&[0u8; 20]);
    // Two 4-byte packets
    for _ in 0..2 {
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&4u32.to_le_bytes());
        buf.extend_from_slice(&[1, 2, 3, 4]);
    }
    assert_eq!(count_pcap_packets(&buf), 2);
    assert_eq!(count_pcap_packets(b"not-a-pcap"), 0);
}

#[test]
fn canonical_probe_result_statuses_never_emit_healthy_or_error() {
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "succeeded": true })
        ),
        ("Succeeded", true)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "succeeded": false, "errorCode": "AuthenticationFailed" })
        ),
        ("AuthFailed", false)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "succeeded": false, "errorCode": "HostKeyChanged" })
        ),
        ("UntrustedIdentity", false)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "succeeded": false, "errorCode": "CertificateUntrusted" })
        ),
        ("UntrustedIdentity", false)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::HostCollection,
            &json!({ "succeeded": false, "errorCode": "Timeout" })
        ),
        ("Failed", false)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::OpenStackCollection,
            &json!({ "status": "PartiallySucceeded" })
        ),
        ("PartiallySucceeded", true)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::VmwareCollection,
            &json!({ "status": "Succeeded" })
        ),
        ("Succeeded", true)
    );
    assert_eq!(
        resolve_agentless_collection_status(
            ProbeIngestQueueKind::StorageArrayCollection,
            &json!({ "status": "Failed" })
        ),
        ("Failed", false)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({ "succeeded": true })),
        ("Succeeded", true)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({ "succeeded": false, "error": "timeout" })),
        ("Failed", false)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({ "status": "PartiallySucceeded" })),
        ("PartiallySucceeded", true)
    );
    assert_eq!(
        resolve_data_probe_status(
            &json!({ "succeeded": false, "errorCode": "AuthenticationFailed" })
        ),
        ("AuthFailed", false)
    );
    assert_eq!(
        resolve_data_probe_status(
            &json!({ "succeeded": false, "errorCode": "CertificateChanged" })
        ),
        ("UntrustedIdentity", false)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({
            "dataStoreId": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "startedAt": "2026-12-20T00:00:00.000Z",
            "snapshot": { "engine": "postgresql", "tables": [] }
        })),
        ("Succeeded", true)
    );
    assert_eq!(
        resolve_data_probe_status(&json!({
            "dataStoreId": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "startedAt": "2026-12-20T00:00:00.000Z",
            "error": "The probe has no environment variable ORDERS_DB_URL."
        })),
        ("Failed", false)
    );
}

#[test]
fn data_security_probe_result_envelope_status_and_findings_are_extracted() {
    let ok_report = json!({
        "dataStoreId": "11111111-1111-1111-1111-111111111111",
        "startedAt": "2026-01-01T00:00:00.000Z",
        "result": {
            "locations": [
                {
                    "location": "public.users.email",
                    "locationKind": "Column",
                    "classifications": [
                        { "dataTypeId": "email-address", "confidence": "High" },
                        { "dataTypeId": "custom:emp-id", "confidence": "Medium" }
                    ]
                },
                {
                    "location": "orders-* › customer.phone",
                    "locationKind": "IndexField",
                    "classifications": [
                        { "dataTypeId": "phone-number", "confidence": "High" }
                    ]
                }
            ],
            "objectsRead": 2,
            "rowsRead": 50,
            "bytesRead": 2048,
            "isComplete": true
        }
    });
    assert_eq!(resolve_data_probe_status(&ok_report), ("Succeeded", true));

    let findings = extract_data_security_findings(&ok_report);
    assert_eq!(findings.len(), 3);
    assert_eq!(findings[0].location, "public.users.email");
    assert_eq!(findings[0].location_kind, "Column");
    assert_eq!(findings[0].data_type_id, "email-address");
    assert_eq!(findings[0].data_category, "Contact and identity");
    assert_eq!(findings[0].data_type_name, "Email address");

    assert_eq!(findings[1].data_type_id, "custom:emp-id");
    assert_eq!(findings[1].data_category, "Custom");

    assert_eq!(findings[2].location, "orders-* › customer.phone");
    assert_eq!(findings[2].location_kind, "IndexField");
    assert_eq!(findings[2].data_type_id, "phone-number");

    let err_report = json!({
        "dataStoreId": "11111111-1111-1111-1111-111111111111",
        "startedAt": "2026-01-01T00:00:00.000Z",
        "error": "The probe has no environment variable PROD_PG."
    });
    assert_eq!(resolve_data_probe_status(&err_report), ("Failed", false));
    assert!(extract_data_security_findings(&err_report).is_empty());

    let empty_malformed = json!({
        "dataStoreId": "11111111-1111-1111-1111-111111111111",
        "startedAt": "2026-01-01T00:00:00.000Z",
        "result": {}
    });
    assert_eq!(
        resolve_data_probe_status(&empty_malformed),
        ("Failed", false)
    );
}
