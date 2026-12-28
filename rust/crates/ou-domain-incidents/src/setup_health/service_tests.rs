use super::*;
use crate::state::{
    InMemoryIncidentsStore, InMemoryOnCallStore, IncidentsSharedParts, ManualClock,
    RecordingNotificationDispatcher, ReferenceAiDraftProvider, ReferenceTranscriptProvider,
};
use ou_base_api::InMemoryAuthResolver;

#[test]
fn setup_health_service_covers_eviction_pool_of_table_of_and_id_of() {
    ou_testkit::trace_everything();
    let hub = SetupHealthHub::default();
    let at = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap_or(DateTime::<Utc>::MIN_UTC);
    let findings = Arc::new(ProjectFindings {
        findings: Vec::new(),
        monitor_count: 0,
        checked_at: iso(at),
        facts: None,
    });
    // Fill to MAX_KEPT_PROJECTS + 2 to exercise both expired retention & oldest eviction!
    for idx in 0..MAX_KEPT_PROJECTS {
        let ts = if idx == 0 {
            at - Duration::minutes(5)
        } else {
            at
        };
        hub.keep(&format!("p-{idx}"), Arc::clone(&findings), ts);
    }
    hub.keep("p-after-retain", Arc::clone(&findings), at);
    // Now fill up again without any expired entries so oldest-written eviction runs!
    hub.keep("p-after-evict", Arc::clone(&findings), at);
    hub.clear();
    assert_eq!(hub.kept("p-after-evict", at), None);

    // pool_of returns Internal error when in-memory store has no PG pool
    let state = IncidentsDomainState::new(
        Arc::new(InMemoryAuthResolver::new("secret")),
        Arc::new(InMemoryIncidentsStore::default()),
        Arc::new(InMemoryOnCallStore::default()),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        "secret-0123456789abcdef0123456789",
        Arc::new(ManualClock::new(at)),
        IncidentsSharedParts::in_process(),
    );
    assert!(matches!(pool_of(&state), Err(DomainError::Internal(_))));

    // table_of across every RecordKind variant
    for kind in [
        RecordKind::Monitor,
        RecordKind::OnCallDutyPolicy,
        RecordKind::OnCallDutyPolicySchedule,
        RecordKind::StatusPage,
        RecordKind::Dashboard,
        RecordKind::Form,
        RecordKind::TelemetryIngestionKey,
        RecordKind::Team,
        RecordKind::IncidentOwnerRule,
        RecordKind::AlertOwnerRule,
        RecordKind::IncidentGroupingRule,
        RecordKind::AlertGroupingRule,
        RecordKind::IncidentEpisodeOwnerRule,
        RecordKind::AlertEpisodeOwnerRule,
        RecordKind::ProjectCallSMSConfig,
        RecordKind::ProjectSmtpConfig,
        RecordKind::WorkspaceProjectAuthToken,
        RecordKind::WorkspaceNotificationRule,
        RecordKind::Probe,
        RecordKind::Runner,
        RecordKind::Host,
        RecordKind::KubernetesCluster,
        RecordKind::DockerHost,
        RecordKind::CloudConnection,
        RecordKind::SecurityEventConnection,
        RecordKind::SecurityEventDestination,
        RecordKind::DataBiConnection,
    ] {
        assert!(table_of(kind).is_some());
    }
    assert_eq!(table_of(RecordKind::Project), None);

    // id_of across String, ObjectID wrapper, null/empty/other
    assert_eq!(id_of(Some(&json!(" abc "))).as_deref(), Some("abc"));
    assert_eq!(
        id_of(Some(&json!({"_type": "ObjectID", "value": " def "}))).as_deref(),
        Some("def")
    );
    assert_eq!(id_of(Some(&json!("   "))), None);
    assert_eq!(id_of(Some(&json!(123))), None);
    assert_eq!(id_of(None), None);
}
