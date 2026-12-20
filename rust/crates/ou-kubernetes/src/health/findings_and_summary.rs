use super::*;

// ---------------------------------------------------------------------------
// What needs attention in a cluster
// ---------------------------------------------------------------------------
//
// People run workloads, not pods: three replicas of `checkout` crash-looping is
// one problem with one page to open - the Deployment - not three. So a pod's
// findings fold into the workload it belongs to when that workload is in the
// inventory. A pod nothing owns is its own finding. A Job is a CronJob's run: only
// the newest run of each CronJob counts, and folds into the CronJob as "Last run
// failed". A part's own page passes `fold_pods: false`: there each of its pods is
// a row of its own.

/// `KubernetesAttentionFinding`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionFinding {
    /// `key`: unique in the cluster, `"Deployment:payments/checkout"`, `"Node:node-3"`.
    pub key: String,
    /// `kind`.
    pub kind: String,
    /// `namespace`.
    pub namespace: String,
    /// `name`.
    pub name: String,
    /// `severity`.
    pub severity: Severity,
    /// `reasons`.
    pub reasons: Vec<HealthText>,
    /// `message`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// `podCount`: how many of its pods need attention, for a workload that has some.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pod_count: Option<u64>,
    /// `pod`: for a claim, a pod in its namespace that mounts it, which the
    /// cluster's Needs attention read adds. The rules leave it out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pod: Option<String>,
}

/// `KUBERNETES_ATTENTION_KIND_ORDER`: the order the kinds are listed in at one
/// severity.
pub const KUBERNETES_ATTENTION_KIND_ORDER: [&str; 11] = [
    "Node",
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "DeploymentConfig",
    "CronJob",
    "Job",
    "Pod",
    "PersistentVolumeClaim",
    "PersistentVolume",
    "HorizontalPodAutoscaler",
];

/// `WORKLOAD_KINDS`: the kinds a pod's findings fold into.
pub(super) fn is_workload_kind(kind: &str) -> bool {
    matches!(
        kind,
        "Deployment" | "StatefulSet" | "DaemonSet" | "Job" | "CronJob" | "DeploymentConfig"
    )
}

/// `kubernetesObjectKey`: `"Kind:namespace/name"`, or `"Kind:name"` for an object
/// with no namespace.
pub fn object_key(kind: &str, namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        format!("{kind}:{name}")
    } else {
        format!("{kind}:{namespace}/{name}")
    }
}

pub(super) fn key_of_row(row: &HealthRow) -> String {
    object_key(
        row.kind.as_deref().unwrap_or(""),
        row.namespace_key.as_deref().unwrap_or(""),
        row.name.as_deref().unwrap_or(""),
    )
}

/// `sameText`: the same template, values and count.
pub(super) fn same_text(a: &HealthText, b: &HealthText) -> bool {
    let values = |text: &HealthText| {
        text.values
            .as_ref()
            .map_or(&[][..], |values| &values.0[..])
            .to_vec()
    };
    a.text == b.text
        && values(a) == values(b)
        && a.plural.as_ref().map(|plural| plural.count)
            == b.plural.as_ref().map(|plural| plural.count)
}

/// `addReasons`: each reason once.
pub(super) fn add_reasons(into: &mut Vec<HealthText>, reasons: Vec<HealthText>) {
    for reason in reasons {
        if !into.iter().any(|existing| same_text(existing, &reason)) {
            into.push(reason);
        }
    }
}

pub(super) fn kind_rank(kind: &str) -> usize {
    KUBERNETES_ATTENTION_KIND_ORDER
        .iter()
        .position(|listed| *listed == kind)
        .unwrap_or(KUBERNETES_ATTENTION_KIND_ORDER.len())
}

/// `sortKubernetesAttentionFindings`: critical first, then by kind
/// ([`KUBERNETES_ATTENTION_KIND_ORDER`], others after), then by namespace and name
/// as `localeCompare` orders them (numbers by their value).
pub fn sort_attention_findings(findings: &mut [AttentionFinding]) {
    findings.sort_by(|a, b| {
        if a.severity != b.severity {
            return if a.severity == Severity::Critical {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        kind_rank(&a.kind)
            .cmp(&kind_rank(&b.kind))
            .then_with(|| locale_compare(&a.namespace, &b.namespace))
            .then_with(|| locale_compare(&a.name, &b.name))
    });
}

/// A JavaScript `Map` keyed by text: a new key goes last, a key set again keeps
/// its place, and one deleted and set again goes last.
#[derive(Debug)]
pub(super) struct OrderedMap<V> {
    pub(super) slots: Vec<Option<(String, V)>>,
    pub(super) index: HashMap<String, usize>,
}

impl<V> OrderedMap<V> {
    pub(super) fn new() -> Self {
        Self {
            slots: Vec::new(),
            index: HashMap::new(),
        }
    }

    pub(super) fn get(&self, key: &str) -> Option<&V> {
        let position = *self.index.get(key)?;
        self.slots
            .get(position)
            .and_then(Option::as_ref)
            .map(|(_, value)| value)
    }

    pub(super) fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        let position = *self.index.get(key)?;
        self.slots
            .get_mut(position)
            .and_then(Option::as_mut)
            .map(|(_, value)| value)
    }

    pub(super) fn set(&mut self, key: String, value: V) {
        if let Some(existing) = self.get_mut(&key) {
            *existing = value;
            return;
        }
        self.index.insert(key.clone(), self.slots.len());
        self.slots.push(Some((key, value)));
    }

    pub(super) fn remove(&mut self, key: &str) -> Option<V> {
        let position = self.index.remove(key)?;
        self.slots
            .get_mut(position)
            .and_then(Option::take)
            .map(|(_, value)| value)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&str, &V)> {
        self.slots
            .iter()
            .flatten()
            .map(|(key, value)| (key.as_str(), value))
    }

    pub(super) fn into_values(self) -> impl Iterator<Item = V> {
        self.slots.into_iter().flatten().map(|(_, value)| value)
    }
}

/// The newest Job of each CronJob, by CronJob key, in the order JavaScript's `Map`
/// keeps them.
pub(super) fn newest_jobs_map<'a>(
    rows: impl IntoIterator<Item = &'a HealthRow>,
) -> OrderedMap<&'a HealthRow> {
    let mut newest: OrderedMap<&HealthRow> = OrderedMap::new();
    for row in rows {
        if row.kind.as_deref() != Some("Job") {
            continue;
        }
        let Some(cron_job) = job_cron_job(row) else {
            continue;
        };
        let key = object_key("CronJob", &cron_job.namespace, &cron_job.name);
        let is_newer = match newest.get(&key) {
            None => true,
            Some(current) => {
                let row_time = row.resource_creation_timestamp.map_or(0, ms);
                let current_time = current.resource_creation_timestamp.map_or(0, ms);
                row_time > current_time
                    || (row_time == current_time
                        && locale_compare(
                            row.name.as_deref().unwrap_or(""),
                            current.name.as_deref().unwrap_or(""),
                        ) == Ordering::Greater)
            }
        };
        if is_newer {
            newest.set(key, row);
        }
    }
    newest
}

/// `getNewestKubernetesJobs`: the newest Job of each CronJob, by when it was created
/// (Kubernetes names them by their scheduled time, so a tie falls back to the
/// name), keyed by the CronJob's [`object_key`], in the order Node's `Map` holds
/// them.
pub fn newest_jobs<'a>(
    rows: impl IntoIterator<Item = &'a HealthRow>,
) -> Vec<(String, &'a HealthRow)> {
    newest_jobs_map(rows)
        .iter()
        .map(|(key, row)| (key.to_string(), *row))
        .collect()
}

#[derive(Debug, Clone)]
pub(super) struct FindingDraft {
    pub(super) key: String,
    pub(super) kind: String,
    pub(super) namespace: String,
    pub(super) name: String,
    pub(super) severity: Option<Severity>,
    pub(super) reasons: Vec<HealthText>,
    pub(super) message: Option<String>,
    // The worst message among its pods, used when it has none of its own.
    pub(super) pod_message: Option<String>,
    pub(super) pod_message_severity: Option<Severity>,
    pub(super) pod_count: u64,
}

/// `draftFor`: the row's draft, made the first time it is asked for.
pub(super) fn draft_for<'d>(
    drafts: &'d mut OrderedMap<FindingDraft>,
    row: &HealthRow,
) -> Option<&'d mut FindingDraft> {
    let key = key_of_row(row);
    if drafts.get(&key).is_none() {
        drafts.set(
            key.clone(),
            FindingDraft {
                key: key.clone(),
                kind: row.kind.clone().unwrap_or_default(),
                namespace: row.namespace_key.clone().unwrap_or_default(),
                name: row.name.clone().unwrap_or_default(),
                severity: None,
                reasons: Vec::new(),
                message: None,
                pod_message: None,
                pod_message_severity: None,
                pod_count: 0,
            },
        );
    }
    drafts.get_mut(&key)
}

/// `getKubernetesAttentionFindings`: what needs attention among the rows, pods
/// folded into their workloads and Jobs into their CronJobs unless `fold_pods` is
/// false (a part's own page), the most urgent first.
pub fn attention_findings(
    rows: &[HealthRow],
    now: DateTime<Utc>,
    fold_pods: bool,
) -> Vec<AttentionFinding> {
    let mut by_key: OrderedMap<&HealthRow> = OrderedMap::new();
    for row in rows {
        let has_kind = row.kind.as_deref().is_some_and(|kind| !kind.is_empty());
        let has_name = row.name.as_deref().is_some_and(|name| !name.is_empty());
        if has_kind && has_name {
            by_key.set(key_of_row(row), row);
        }
    }
    let known: Vec<&HealthRow> = by_key.iter().map(|(_, row)| *row).collect();
    let newest = newest_jobs_map(known.iter().copied());

    // A CronJob's run that a newer run replaced is history: neither it nor its
    // pods need attention.
    let is_superseded_job = |job: &HealthRow| {
        job_cron_job(job).is_some_and(|cron_job| {
            newest
                .get(&object_key("CronJob", &cron_job.namespace, &cron_job.name))
                .is_some_and(|newest| key_of_row(newest) != key_of_row(job))
        })
    };

    let mut drafts: OrderedMap<FindingDraft> = OrderedMap::new();

    for row in &known {
        match row.kind.as_deref() {
            Some("Pod") => continue,
            Some("Job") if is_superseded_job(row) => continue,
            _ => {}
        }
        let assessment = assess_resource(row, now);
        if assessment.severity.is_none() {
            continue;
        }
        if let Some(draft) = draft_for(&mut drafts, row) {
            draft.severity = worse(draft.severity, assessment.severity);
            add_reasons(&mut draft.reasons, assessment.reasons);
            draft.message = either_message(draft.message.take(), assessment.message);
        }
    }

    for row in &known {
        if row.kind.as_deref() != Some("Pod") {
            continue;
        }
        let assessment = assess_pod(row, now);
        if assessment.severity.is_none() {
            continue;
        }
        let owner = pod_workload(row).and_then(|workload| {
            by_key
                .get(&object_key(
                    &workload.kind,
                    &workload.namespace,
                    &workload.name,
                ))
                .copied()
        });
        if owner
            .is_some_and(|owner| owner.kind.as_deref() == Some("Job") && is_superseded_job(owner))
        {
            continue;
        }
        let folds_into = owner
            .filter(|owner| fold_pods && is_workload_kind(owner.kind.as_deref().unwrap_or("")));
        match folds_into {
            None => {
                if let Some(draft) = draft_for(&mut drafts, row) {
                    draft.severity = worse(draft.severity, assessment.severity);
                    add_reasons(&mut draft.reasons, assessment.reasons);
                    draft.message = either_message(draft.message.take(), assessment.message);
                }
            }
            Some(owner) => {
                if let Some(draft) = draft_for(&mut drafts, owner) {
                    draft.severity = worse(draft.severity, assessment.severity);
                    add_reasons(&mut draft.reasons, assessment.reasons);
                    draft.pod_count += 1;
                    let is_worse_message = draft.pod_message.as_deref().is_none_or(str::is_empty)
                        || (assessment.severity == Some(Severity::Critical)
                            && draft.pod_message_severity != Some(Severity::Critical));
                    if let Some(message) = assessment.message.filter(|message| !message.is_empty())
                    {
                        if is_worse_message {
                            draft.pod_message = Some(message);
                            draft.pod_message_severity = assessment.severity;
                        }
                    }
                }
            }
        }
    }

    // A CronJob's newest run that needs attention is the CronJob's: "Last run
    // failed", and why. Folded only when the CronJob is in the inventory, so the
    // row always opens a page that exists.
    if fold_pods {
        for (cron_job_key, job) in newest.iter() {
            let Some(job_draft) = drafts.get(&key_of_row(job)).cloned() else {
                continue;
            };
            let Some(cron_job) = by_key.get(cron_job_key).copied() else {
                continue;
            };
            if job_draft.severity.is_none() {
                continue;
            }
            let failed = assess_job(job).severity.is_some();
            let mut reasons: Vec<HealthText> = Vec::new();
            if failed {
                reasons.push(text(REASON_LAST_RUN_FAILED));
            }
            reasons.extend(
                job_draft
                    .reasons
                    .iter()
                    .filter(|reason| reason.text != REASON_FAILED)
                    .cloned(),
            );
            if let Some(draft) = draft_for(&mut drafts, cron_job) {
                draft.severity = worse(draft.severity, job_draft.severity);
                add_reasons(&mut draft.reasons, reasons);
                draft.message = either_message(
                    either_message(draft.message.take(), job_draft.message.clone()),
                    job_draft.pod_message.clone(),
                );
                draft.pod_count += job_draft.pod_count;
            }
            drafts.remove(&job_draft.key);
        }
    }

    let mut findings: Vec<AttentionFinding> = drafts
        .into_values()
        .filter_map(|draft| {
            let severity = draft.severity?;
            Some(AttentionFinding {
                key: draft.key,
                kind: draft.kind,
                namespace: draft.namespace,
                name: draft.name,
                severity,
                reasons: draft.reasons,
                message: either_message(draft.message, draft.pod_message)
                    .filter(|message| !message.is_empty()),
                pod_count: (draft.pod_count > 0).then_some(draft.pod_count),
                pod: None,
            })
        })
        .collect();
    sort_attention_findings(&mut findings);
    findings
}

/// `assessKubernetesCronJobWithRuns`: a CronJob's own verdict once its runs are
/// known: "Last run failed" when its newest Job failed, else its schedule's state.
pub fn assess_cron_job_with_runs(cron_job: &HealthRow, jobs: &[HealthRow]) -> HealthAssessment {
    let own = assess_cron_job(cron_job);
    let namespace = cron_job.namespace_key.as_deref().unwrap_or("");
    let name = cron_job.name.as_deref();
    let runs = jobs.iter().filter(|job| {
        job_cron_job(job)
            .is_some_and(|owner| Some(owner.name.as_str()) == name && owner.namespace == namespace)
    });
    let newest = newest_jobs_map(runs);
    let Some(newest) = newest
        .get(&object_key("CronJob", namespace, name.unwrap_or("")))
        .copied()
    else {
        return own;
    };
    if read_boolean(as_object(cron_job.spec.as_ref()), "suspend") {
        return own;
    }
    let run = assess_job(newest);
    let Some(severity) = run.severity else {
        return own;
    };
    let mut reasons = vec![text(REASON_LAST_RUN_FAILED)];
    reasons.extend(
        run.reasons
            .into_iter()
            .filter(|reason| reason.text != REASON_FAILED),
    );
    HealthAssessment {
        severity: Some(severity),
        status: text(STATUS_LAST_RUN_FAILED),
        tone: if severity == Severity::Critical {
            Tone::Danger
        } else {
            Tone::Warning
        },
        reasons,
        message: run.message,
        since: run.since,
        container: None,
    }
}

// ---------------------------------------------------------------------------
// How a pod counts in its cluster's hero
// ---------------------------------------------------------------------------

/// `KubernetesPodStatusBucket`: each pod once, by what kubectl's STATUS column
/// would say of it. A pod whose container cannot run reads "CrashLoopBackOff"
/// there, not "Running", although that is still its phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PodStatusBucket {
    /// `running`.
    Running,
    /// `pending`.
    Pending,
    /// `cannotRun`: a container that cannot run; the bucket's reason says which word.
    CannotRun,
    /// `failed`.
    Failed,
    /// `succeeded`.
    Succeeded,
    /// `unknown`: Kubernetes' own Unknown phase, the pod's node stopped reporting it.
    Unknown,
    /// `noData`: no phase recorded yet, never a problem.
    NoData,
}

impl PodStatusBucket {
    /// As Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Pending => "pending",
            Self::CannotRun => "cannotRun",
            Self::Failed => "failed",
            Self::Succeeded => "succeeded",
            Self::Unknown => "unknown",
            Self::NoData => "noData",
        }
    }
}

/// `KubernetesPodStatusBucketOf`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PodStatusBucketOf {
    /// `bucket`.
    pub bucket: PodStatusBucket,
    /// `reason`: for CannotRun, the word kubectl shows ("CrashLoopBackOff", "Init:Error").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `getKubernetesPodStatusBucket`: a pod that cannot run is exactly one the rules
/// call critical; the rest go by their phase.
pub fn pod_status_bucket(row: &HealthRow, now: DateTime<Utc>) -> PodStatusBucketOf {
    let assessment = assess_pod(row, now);
    if assessment.severity == Some(Severity::Critical) {
        return PodStatusBucketOf {
            bucket: PodStatusBucket::CannotRun,
            reason: assessment.status.value("reason").and_then(non_empty),
        };
    }
    let bucket = match pod_phase(row, as_object(row.status.as_ref())) {
        "Running" => PodStatusBucket::Running,
        "Pending" => PodStatusBucket::Pending,
        "Failed" => PodStatusBucket::Failed,
        "Succeeded" => PodStatusBucket::Succeeded,
        "Unknown" => PodStatusBucket::Unknown,
        _ => PodStatusBucket::NoData,
    };
    PodStatusBucketOf {
        bucket,
        reason: None,
    }
}

/// The cluster's health, as its pill says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum ClusterHealth {
    /// Nothing needs attention.
    Healthy,
    /// Something needs a look.
    Degraded,
    /// Something is critical.
    Unhealthy,
}

impl ClusterHealth {
    /// As Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "Healthy",
            Self::Degraded => "Degraded",
            Self::Unhealthy => "Unhealthy",
        }
    }
}

/// `getKubernetesClusterHealth`: from the severities of what needs attention,
/// anything critical makes it Unhealthy, anything else Degraded, nothing Healthy.
pub fn cluster_health(severities: impl IntoIterator<Item = Severity>) -> ClusterHealth {
    let mut any = false;
    for severity in severities {
        if severity == Severity::Critical {
            return ClusterHealth::Unhealthy;
        }
        any = true;
    }
    if any {
        ClusterHealth::Degraded
    } else {
        ClusterHealth::Healthy
    }
}
