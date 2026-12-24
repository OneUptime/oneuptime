//! A probe asks for what it collects and checks when its server says that there is some
//! (`ProbePendingWork.ts`).

use super::*;

/// The work that is asked for every few seconds: its name in the hints, and its route.
const KINDS: [(&str, &str); 6] = [
    ("hostCollection", "host/work"),
    ("vmware", "vmware/work"),
    ("xcpNg", "xcp-ng/work"),
    ("storageArray", "storage-array/work"),
    ("openStackWork", "openstack/work"),
    ("openStackChecks", "openstack/checks/work"),
];

/// A OneUptime that has nothing for its probe to do, and says when it will have.
#[derive(Clone, Default)]
struct Server {
    due_in_ms: Arc<Mutex<Value>>,
    asked_for: Arc<Mutex<Vec<&'static str>>>,
}

impl Server {
    fn hints(&self) -> Value {
        let waiting: serde_json::Map<String, Value> = KINDS
            .map(|(kind, _)| (kind.to_string(), json!(false)))
            .into_iter()
            .collect();
        json!({
            "pendingWork": waiting,
            "pendingWorkDueInMs": *self.due_in_ms.lock(),
            "pendingWorkRefreshInMs": 5000,
        })
    }

    fn routes(&self) -> Router {
        let mut routes = Router::new().route(
            "/probe-ingest/probe/pending-work",
            post(|State(server): State<Server>| async move {
                // Every answer takes a while.
                tokio::time::sleep(Duration::from_millis(5)).await;
                Json(server.hints())
            }),
        );
        for (kind, route) in KINDS {
            routes = routes.route(
                &format!("/probe-ingest/probe/{route}"),
                post(move |State(server): State<Server>| async move {
                    server.asked_for.lock().push(kind);
                    Json(json!({}))
                }),
            );
        }
        routes.with_state(self.clone())
    }

    /// What `probe` asks for on its next tick, on which it also asks for the hints.
    async fn asked_for_on_a_tick_of(&self, probe: &ProbeDaemon) -> Vec<&'static str> {
        probe.pending_work.mark_refresh_asked(0);
        probe
            .run_fast_auxiliary_tick(&DaemonWakeups::default())
            .await;
        std::mem::take(&mut *self.asked_for.lock())
    }
}

#[tokio::test]
async fn a_probe_asks_for_no_work_before_it_is_due() -> TestResult {
    let server = Server::default();
    let url = format!("http://{}", serve(server.routes()).await?);
    let probe = ProbeDaemon::new(daemon_config(&url, &[])?)?;
    probe
        .pending_work
        .update_from_alive_response(&server.hints(), now_epoch_ms());

    // It asks for all once, as nobody else knows what it had when it was stopped.
    let all = KINDS.map(|(kind, _)| kind);
    assert_eq!(server.asked_for_on_a_tick_of(&probe).await, all);
    // Then for none that is not due,
    assert!(server.asked_for_on_a_tick_of(&probe).await.is_empty());
    // and for that which is.
    for kind in all {
        *server.due_in_ms.lock() = json!({ kind: 0 });
        assert_eq!(server.asked_for_on_a_tick_of(&probe).await, [kind]);
    }
    *server.due_in_ms.lock() = json!({ "hostCollection": 60_000 });
    assert!(server.asked_for_on_a_tick_of(&probe).await.is_empty());
    Ok(())
}
