//! Who declares the object a kubectl fix changes, and what the fix changed on it, as the fix's
//! command plan keeps them (Node's `Types/AutoRemediation/AiRemediationGitOps.ts`).
//!
//! A kubectl change to what Argo CD, Flux or a Helm release declares does not last: Argo CD
//! with self-heal puts it back within seconds, Flux at its next reconciliation, a Helm release
//! at its next upgrade. So who declares the object is kept with the command
//! ([`CommandGitOps`]), and so is what the command changed on it ([`RevertWatch`]): verification
//! reads the object again, and notices the fix put back.
//!
//! What is stored came from the cluster: it is held to lengths, and what is malformed is left
//! out. It describes a command; it never decides whether one runs.

use ou_model_hooks::js;
use serde::Serialize;
use serde_json::{Map, Value};

/// The most fields a watch keeps of what a fix changed.
pub const MAX_WATCHED_FIELDS: usize = 20;
/// The most of a watched value.
pub const MAX_WATCHED_VALUE_CHARS: usize = 300;
/// The most of a watched field's path.
pub const MAX_WATCHED_PATH_CHARS: usize = 300;
/// The most of a sentence about who declares an object.
pub const MAX_GITOPS_TEXT_CHARS: usize = 1000;
/// The most of a name a cluster gave.
const MAX_GITOPS_NAME_CHARS: usize = 253;
/// The most of a time, as text.
const MAX_TIME_CHARS: usize = 64;
/// The most of an id.
const MAX_ID_CHARS: usize = 64;
/// The most file paths a lasting pull request names.
const MAX_LASTING_FIX_PATHS: usize = 5;

stored_names! {
    /// What declares an object: a controller that applies git, or a Helm release.
    pub enum GitOpsController {
        /// Argo CD.
        ArgoCd = "ArgoCD",
        /// Flux.
        Flux = "Flux",
        /// Helm, which changes its release only when someone upgrades it.
        Helm = "Helm",
    }
}

/// Who declares the object a kubectl command changes, and what it does with the change
/// (`AiRemediationCommandGitOps`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandGitOps {
    /// What declares it.
    pub controller: GitOpsController,
    /// The kind of the object that declares it: an Argo CD "Application", a Flux
    /// "Kustomization" or "HelmRelease", a Helm "release".
    pub owner_kind: String,
    /// Its name; empty when the object's markers say who, but not which one.
    pub owner_name: String,
    /// Its namespace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_namespace: Option<String>,
    /// The marker it was read from.
    pub evidence: String,
    /// The repository a marker on the object names, as a path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository_hint: Option<String>,
    /// The object whose markers were read: the workload a pod belongs to.
    pub object_kind: String,
    /// Its name.
    pub object_name: String,
    /// Its namespace.
    pub object_namespace: String,
    /// Whether the change is put back to what is declared.
    pub puts_back: bool,
    /// Whether that happens with nobody deploying: Argo CD and Flux, not a Helm release.
    pub reconciles_on_its_own: bool,
    /// What happens to the change, in OneUptime's words.
    pub summary: String,
}

impl CommandGitOps {
    /// The facts `value` holds, or none when they are missing or malformed
    /// (`AiRemediationGitOpsUtil.parseCommandGitOps`).
    pub fn parse(value: Option<&Value>) -> Option<Self> {
        let facts = value?.as_object()?;
        let controller = facts
            .get("controller")
            .and_then(Value::as_str)
            .and_then(GitOpsController::from_value)?;
        let name = |key: &str| text(facts, key, MAX_GITOPS_NAME_CHARS);
        Some(Self {
            controller,
            owner_kind: name("ownerKind").unwrap_or_default(),
            owner_name: name("ownerName").unwrap_or_default(),
            owner_namespace: said(name("ownerNamespace")),
            evidence: text(facts, "evidence", MAX_GITOPS_TEXT_CHARS).unwrap_or_default(),
            repository_hint: said(name("repositoryHint")),
            object_kind: said(name("objectKind"))?,
            object_name: said(name("objectName"))?,
            object_namespace: name("objectNamespace")?,
            puts_back: is_true(facts, "putsBack"),
            reconciles_on_its_own: is_true(facts, "reconcilesOnItsOwn"),
            summary: text(facts, "summary", MAX_GITOPS_TEXT_CHARS).unwrap_or_default(),
        })
    }

    /// Who declares the object, as a sentence names it: 'Argo CD Application "shop"',
    /// 'Flux Kustomization "apps" (namespace flux-system)' (`describeGitOpsOwner`).
    pub fn describe(&self) -> String {
        let name = if self.owner_name.is_empty() {
            String::new()
        } else {
            format!(" \"{}\"", self.owner_name)
        };
        let namespace = self
            .owner_namespace
            .as_ref()
            .map(|namespace| format!(" (namespace {namespace})"))
            .unwrap_or_default();
        let kind = if self.owner_kind.is_empty() {
            "release"
        } else {
            self.owner_kind.as_str()
        };
        match self.controller {
            GitOpsController::Helm if name.is_empty() => "a Helm release".to_string(),
            GitOpsController::Helm => format!("Helm release{name}{namespace}"),
            GitOpsController::ArgoCd => format!("Argo CD {kind}{name}{namespace}"),
            GitOpsController::Flux => format!("Flux {kind}{name}{namespace}"),
        }
    }
}

/// One field a kubectl fix changed on its object, as JSON text on either side of the change; a
/// side the field was not on has none (`AiRemediationWatchedField`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchedField {
    /// Its path, dotted, a list's items by their name:
    /// `spec.template.spec.containers[app].image`.
    pub path: String,
    /// Its value before the fix.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// Its value after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// What a kubectl fix changed on the one object it named, read just before and just after it
/// ran (`AiRemediationRevertWatch`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RevertWatch {
    /// The object's kind, as kubectl reads it.
    pub kind: String,
    /// Its name.
    pub name: String,
    /// Its namespace.
    pub namespace: String,
    /// Whether the fix deleted it: it is back once it exists again.
    #[serde(skip_serializing_if = "is_false")]
    pub deleted: bool,
    /// The fields the fix changed.
    pub fields: Vec<WatchedField>,
    /// Whether it changed more than are kept.
    #[serde(skip_serializing_if = "is_false")]
    pub more_fields: bool,
    /// When the change was read.
    pub captured_at: String,
    /// When verification last read the object.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_checked_at: Option<String>,
    /// When verification found it back at what it was before the fix.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub put_back_at: Option<String>,
    /// The fields it found back.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub put_back_fields: Vec<String>,
}

impl RevertWatch {
    /// The watch `value` holds, or none when it is missing or malformed - one that watches
    /// nothing is none (`AiRemediationGitOpsUtil.parseRevertWatch`).
    pub fn parse(value: Option<&Value>) -> Option<Self> {
        let watch = value?.as_object()?;
        let name = |key: &str| said(text(watch, key, MAX_GITOPS_NAME_CHARS));
        let time = |key: &str| said(text(watch, key, MAX_TIME_CHARS));
        let (kind, object, namespace) = (name("kind")?, name("name")?, name("namespace")?);
        let captured_at = time("capturedAt")?;
        let fields: Vec<WatchedField> = watch
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(MAX_WATCHED_FIELDS)
            .filter_map(|field| {
                let field = field.as_object()?;
                Some(WatchedField {
                    path: said(text(field, "path", MAX_WATCHED_PATH_CHARS))?,
                    before: text(field, "before", MAX_WATCHED_VALUE_CHARS),
                    after: text(field, "after", MAX_WATCHED_VALUE_CHARS),
                })
            })
            .collect();
        let deleted = is_true(watch, "deleted");
        if fields.is_empty() && !deleted {
            return None;
        }
        Some(Self {
            kind,
            name: object,
            namespace,
            deleted,
            fields,
            more_fields: is_true(watch, "moreFields"),
            captured_at,
            last_checked_at: time("lastCheckedAt"),
            put_back_at: time("putBackAt"),
            put_back_fields: watch
                .get("putBackFields")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .take(MAX_WATCHED_FIELDS)
                .map(|path| js::slice(path, MAX_WATCHED_PATH_CHARS).to_string())
                .collect(),
        })
    }
}

stored_names! {
    /// What asked for a fix's lasting pull request.
    pub enum LastingFixReason {
        /// The change is one Argo CD or Flux puts back on its own.
        TemporaryMutation = "temporary-mutation",
        /// Verification found it put back.
        ControllerPutBack = "controller-put-back",
    }
}

stored_names! {
    /// How a fix's lasting pull request stands.
    pub enum LastingFixStatus {
        /// A code task is opening it.
        Enqueued = "enqueued",
        /// It waits for a person's click on the fix's card.
        Proposed = "proposed",
        /// It was proposed, and the fix it would keep was rolled back.
        Withdrawn = "withdrawn",
    }
}

/// The pull request that keeps a kubectl fix where its object is declared, as the command it is
/// for keeps it (`AiRemediationGitOpsLastingFix`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitOpsLastingFix {
    /// How it stands.
    pub status: LastingFixStatus,
    /// What asked for it.
    pub trigger_reason: LastingFixReason,
    /// The repository that declares the object.
    pub repository_id: String,
    /// Its name, `organization/repository`.
    pub repository_full_name: String,
    /// The code task opening it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// The files that matched the object.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub matched_paths: Vec<String>,
    /// When it was asked for.
    pub triggered_at: String,
    /// Whether a private incident or alert was left out of it.
    #[serde(skip_serializing_if = "is_false")]
    pub redacted_private_record: bool,
}

impl GitOpsLastingFix {
    /// The pull request `value` holds, or none when it is missing or malformed
    /// (`AiRemediationGitOpsUtil.parseLastingFix`).
    pub fn parse(value: Option<&Value>) -> Option<Self> {
        let fix = value?.as_object()?;
        let named = |key: &str| fix.get(key).and_then(Value::as_str);
        Some(Self {
            status: named("status").and_then(LastingFixStatus::from_value)?,
            trigger_reason: named("triggerReason").and_then(LastingFixReason::from_value)?,
            repository_id: said(text(fix, "repositoryId", MAX_ID_CHARS))?,
            repository_full_name: said(text(fix, "repositoryFullName", MAX_GITOPS_NAME_CHARS))?,
            task_id: said(text(fix, "taskId", MAX_ID_CHARS)),
            matched_paths: fix
                .get("matchedPaths")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|path| !js::trim(path).is_empty())
                .take(MAX_LASTING_FIX_PATHS)
                .map(|path| js::slice(path, MAX_WATCHED_PATH_CHARS).to_string())
                .collect(),
            triggered_at: said(text(fix, "triggeredAt", MAX_TIME_CHARS))?,
            redacted_private_record: is_true(fix, "redactedPrivateRecord"),
        })
    }
}

/// The text at `key`, held to `max` characters (`readString`).
fn text(object: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    let value = object.get(key)?.as_str()?;
    Some(js::slice(value, max).to_string())
}

/// `value` when it says something.
fn said(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.is_empty())
}

fn is_true(object: &Map<String, Value>, key: &str) -> bool {
    object.get(key) == Some(&Value::Bool(true))
}

fn is_false(value: &bool) -> bool {
    !value
}
