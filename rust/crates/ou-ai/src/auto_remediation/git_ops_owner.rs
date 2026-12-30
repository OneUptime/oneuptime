//! Who declares a Kubernetes object - Argo CD, Flux or a Helm release - read from the markers
//! each leaves on what it manages, and what that means for a kubectl change of it (Node's
//! `Utils/AiRemediation/GitOpsOwnership.ts`).
//!
//! A controller wins over Helm: Flux's HelmReleases install through Helm, and Argo CD renders
//! charts, so their objects carry Helm's markers too. The label `app.kubernetes.io/instance`
//! alone names nobody: every chart sets it. An object is cluster data nobody vouches for: a
//! marker that is no Kubernetes name still says who, and never which one.

use serde_json::{Map, Value};

use super::git_ops::{CommandGitOps, GitOpsController};
use ou_kubectl_policy::NamedObject;

/// The longest name Kubernetes takes.
const MAX_NAME_CHARS: usize = 253;
/// Where a marker names the repository an object is declared in.
const REPOSITORY_KEYS: [&str; 9] = [
    "argocd.argoproj.io/source-repo",
    "gitops.oneuptime.com/repository",
    "gitops-repo",
    "gitops_repo",
    "gitops.repo",
    "org.opencontainers.image.source",
    "repository",
    "git-repo",
    "source-repo",
];
const ARGOCD_TRACKING_ID: &str = "argocd.argoproj.io/tracking-id";
const ARGOCD_INSTANCE: &str = "argocd.argoproj.io/instance";
const FLUX_HELM_NAME: &str = "helm.toolkit.fluxcd.io/name";
const FLUX_HELM_NAMESPACE: &str = "helm.toolkit.fluxcd.io/namespace";
const FLUX_KUSTOMIZE_NAME: &str = "kustomize.toolkit.fluxcd.io/name";
const FLUX_KUSTOMIZE_NAMESPACE: &str = "kustomize.toolkit.fluxcd.io/namespace";
const HELM_NAME: &str = "meta.helm.sh/release-name";
const HELM_NAMESPACE: &str = "meta.helm.sh/release-namespace";
const MANAGED_BY: &str = "app.kubernetes.io/managed-by";
const APP_INSTANCE: &str = "app.kubernetes.io/instance";
const LAST_APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";
const ARGOCD_MANAGER: &str = "argocd-controller";
const FLUX_KUSTOMIZE_MANAGER: &str = "kustomize-controller";
const FLUX_HELM_MANAGER: &str = "helm-controller";
const HELM_MANAGER: &str = "helm";

/// What declares an object (`AiRemediationGitOpsOwner`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    /// What applies it.
    pub controller: GitOpsController,
    /// The kind of the object that declares it.
    pub kind: &'static str,
    /// Its name; empty when the markers do not say.
    pub name: String,
    /// Its namespace.
    pub namespace: Option<String>,
    /// The marker it was read from.
    pub evidence: String,
    /// The repository a marker on the object names.
    pub repository_hint: Option<String>,
}

/// The labels or annotations of `object`.
fn markers<'a>(object: &'a Value, key: &str) -> Option<&'a Map<String, Value>> {
    object["metadata"][key].as_object()
}

/// A marker's value, when it has one.
fn marker<'a>(object: &'a Value, kind: &str, key: &str) -> Option<&'a str> {
    markers(object, kind)?
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// `value` when it is a Kubernetes name, else nothing (`cleanMarkerValue`).
fn name_of(value: Option<&str>) -> String {
    let value = value.unwrap_or_default().trim();
    let is_end = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let is_name = value.len() <= MAX_NAME_CHARS
        && value.starts_with(is_end)
        && value.ends_with(is_end)
        && value.chars().all(|c| is_end(c) || c == '-' || c == '.');
    if is_name {
        value.to_string()
    } else {
        String::new()
    }
}

/// The repository a marker names: a slug or an address, and no other text
/// (`readGitOpsRepositoryHint`).
fn repository_hint(object: &Value) -> Option<String> {
    ["annotations", "labels"]
        .into_iter()
        .filter_map(|kind| markers(object, kind))
        .flatten()
        .filter(|(key, _)| REPOSITORY_KEYS.contains(&key.trim().to_lowercase().as_str()))
        .filter_map(|(_, value)| value.as_str().map(str::trim))
        .find(|value| {
            (3..=MAX_NAME_CHARS).contains(&value.len())
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._:/@-".contains(c))
        })
        .map(str::to_string)
}

/// The entries of `metadata.managedFields`: who wrote what.
fn managed_fields(object: &Value) -> impl Iterator<Item = (&str, &Value)> {
    object["metadata"]["managedFields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| Some((entry["manager"].as_str()?, &entry["fieldsV1"])))
}

/// Who declares `object`; none when nothing on it says so (`readGitOpsOwner`).
pub fn owner_of(object: &Value) -> Option<Owner> {
    let label = |key: &str| marker(object, "labels", key);
    let annotation = |key: &str| marker(object, "annotations", key);
    let is_managed_by = |manager: &str| managed_fields(object).any(|(writer, _)| writer == manager);
    let namespace = |value: Option<&str>| Some(name_of(value)).filter(|name| !name.is_empty());
    let owner = |controller, kind, name: String, namespace, evidence: String| {
        Some(Owner {
            controller,
            kind,
            name,
            namespace,
            evidence,
            repository_hint: repository_hint(object),
        })
    };
    const ARGO: GitOpsController = GitOpsController::ArgoCd;
    const FLUX: GitOpsController = GitOpsController::Flux;
    const HELM: GitOpsController = GitOpsController::Helm;

    if let Some(tracking) = annotation(ARGOCD_TRACKING_ID) {
        let (name, namespace) = tracked_application(tracking);
        return owner(
            ARGO,
            "Application",
            name,
            namespace,
            format!("annotation {ARGOCD_TRACKING_ID}"),
        );
    }
    if let Some(instance) = label(ARGOCD_INSTANCE) {
        let evidence = format!("label {ARGOCD_INSTANCE}");
        return owner(ARGO, "Application", name_of(Some(instance)), None, evidence);
    }
    if is_managed_by(ARGOCD_MANAGER) {
        // Argo CD's label tracking names the Application in this label.
        let name = name_of(label(APP_INSTANCE));
        let evidence = format!("field manager {ARGOCD_MANAGER}");
        return owner(ARGO, "Application", name, None, evidence);
    }
    if let Some(name) = label(FLUX_HELM_NAME) {
        let namespace = namespace(label(FLUX_HELM_NAMESPACE));
        let evidence = format!("label {FLUX_HELM_NAME}");
        return owner(
            FLUX,
            "HelmRelease",
            name_of(Some(name)),
            namespace,
            evidence,
        );
    }
    if let Some(name) = label(FLUX_KUSTOMIZE_NAME) {
        let namespace = namespace(label(FLUX_KUSTOMIZE_NAMESPACE));
        let evidence = format!("label {FLUX_KUSTOMIZE_NAME}");
        return owner(
            FLUX,
            "Kustomization",
            name_of(Some(name)),
            namespace,
            evidence,
        );
    }
    for (manager, kind) in [
        (FLUX_HELM_MANAGER, "HelmRelease"),
        (FLUX_KUSTOMIZE_MANAGER, "Kustomization"),
    ] {
        if is_managed_by(manager) {
            let evidence = format!("field manager {manager}");
            return owner(FLUX, kind, String::new(), None, evidence);
        }
    }
    if let Some(name) = annotation(HELM_NAME) {
        let namespace = namespace(annotation(HELM_NAMESPACE));
        let evidence = format!("annotation {HELM_NAME}");
        return owner(HELM, "release", name_of(Some(name)), namespace, evidence);
    }
    if label(MANAGED_BY).is_some_and(|manager| manager.eq_ignore_ascii_case("helm")) {
        let name = name_of(label(APP_INSTANCE));
        let evidence = format!("label {MANAGED_BY}=Helm");
        return owner(HELM, "release", name, None, evidence);
    }
    if is_managed_by(HELM_MANAGER) {
        let evidence = format!("field manager {HELM_MANAGER}");
        return owner(HELM, "release", String::new(), None, evidence);
    }
    None
}

/// The Application a tracking id names, "<app>:<group>/<kind>:<namespace>/<name>", and its
/// namespace where that is not Argo CD's own: "<namespace>_<app>" (`parseArgoCdTrackingId`).
fn tracked_application(tracking: &str) -> (String, Option<String>) {
    let app = tracking.split(':').next().unwrap_or_default().trim();
    match app
        .split_once('_')
        .filter(|(namespace, _)| !namespace.is_empty())
    {
        None => (name_of(Some(app)), None),
        Some((namespace, name)) => {
            let (namespace, name) = (name_of(Some(namespace)), name_of(Some(name)));
            if namespace.is_empty() || name.is_empty() {
                (String::new(), None)
            } else {
                (name, Some(namespace))
            }
        }
    }
}

/// The object that made `object` - a ReplicaSet's Deployment, a Job's CronJob - by its kind and
/// name (`readControllerReference`).
pub fn maker_of(object: &Value) -> Option<(String, String)> {
    object["metadata"]["ownerReferences"]
        .as_array()?
        .iter()
        .filter(|reference| reference["controller"] == Value::Bool(true))
        .find_map(|reference| {
            let kind = reference["kind"].as_str()?.to_lowercase();
            let name = name_of(reference["name"].as_str());
            // Both are read again with kubectl: a word and a name, or they are not followed.
            let is_kind = kind.len() <= 63
                && kind.starts_with(|c: char| c.is_ascii_lowercase())
                && kind
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
            (is_kind && !name.is_empty()).then_some((kind, name))
        })
}

/// Whether what declares `object` sets its replica count; none when the object does not say
/// (`declaresReplicas`).
fn declares_replicas(object: &Value, owner: &Owner) -> Option<bool> {
    let manager = match (owner.controller, owner.kind) {
        (GitOpsController::ArgoCd, _) => ARGOCD_MANAGER,
        (GitOpsController::Flux, "HelmRelease") => FLUX_HELM_MANAGER,
        (GitOpsController::Flux, _) => FLUX_KUSTOMIZE_MANAGER,
        (GitOpsController::Helm, _) => HELM_MANAGER,
    };
    let mut written = managed_fields(object)
        .filter(|(writer, _)| *writer == manager)
        .map(|(_, fields)| fields["f:spec"].get("f:replicas").is_some())
        .peekable();
    if written.peek().is_some() {
        return Some(written.any(|sets| sets));
    }
    let applied: Value = serde_json::from_str(marker(object, "annotations", LAST_APPLIED)?).ok()?;
    Some(applied["spec"].get("replicas").is_some())
}

/// What a change does to what its owner declares (`GitOpsChangeEffect`).
struct Effect {
    /// Whether the owner puts it back.
    puts_back: bool,
    /// What the change touches.
    edits: String,
    /// What becomes of a change that is not put back, and does not stay either.
    instead: Option<&'static str>,
}

/// What the change `target` of `object` does to what `owner` declares, as Argo CD, Flux and Helm
/// were seen to treat each (`classifyGitOpsChange`). Flux's kustomize controller removes what
/// kubectl added as well as what it changed; the others leave what git does not declare alone.
fn effect_of(target: &NamedObject, object: &Value, owner: &Owner) -> Effect {
    let removes_additions =
        owner.controller == GitOpsController::Flux && owner.kind == "Kustomization";
    let effect = |puts_back: bool, edits: &str| Effect {
        puts_back,
        edits: edits.to_string(),
        instead: None,
    };
    match (target.verb.as_str(), target.subcommand.as_str()) {
        ("rollout", "restart") if removes_additions => Effect {
            instead: Some("Flux removes that annotation at its next reconciliation, which restarts the pods once more rather than undoing the restart"),
            ..effect(false, "a restart annotation on its pod template")
        },
        ("rollout", "restart") => effect(
            false,
            "a restart annotation on its pod template, which is not something git declares",
        ),
        ("rollout", "pause") if removes_additions => effect(true, "its paused flag"),
        ("rollout", "pause" | "resume") => effect(
            false,
            "its paused flag, which manifests rarely declare (while it is paused, a deploy from git does not roll out)",
        ),
        ("rollout", _) => effect(true, "its pod template, back to an earlier revision"),
        ("scale", _) if declares_replicas(object, owner) == Some(false) => effect(
            false,
            "its replica count, which it leaves to the cluster (as with an autoscaler)",
        ),
        ("scale", _) => effect(true, "its replica count"),
        ("set", "image") => effect(true, "a container image"),
        ("set", "env") => effect(true, "a container's environment"),
        ("set", "resources") => effect(true, "a container's resources"),
        ("set", "") => effect(true, "its fields"),
        ("set", what) => effect(true, &format!("its {what}")),
        ("delete", _) => effect(true, "deletes it, and it is recreated"),
        ("label", _) if removes_additions => effect(true, "a label"),
        ("label", _) => effect(false, "a label it does not declare"),
        ("annotate", _) if removes_additions => effect(true, "an annotation"),
        ("annotate", _) => effect(false, "an annotation it does not declare"),
        ("create", _) => effect(false, "a new object it does not track"),
        _ => effect(true, "fields it declares"),
    }
}

impl CommandGitOps {
    /// Who declares `kind/name`, read as `object`, and what they do with the change `target`
    /// (`describeGitOpsChange`).
    pub fn of_change(
        target: &NamedObject,
        object: &Value,
        owner: Owner,
        (kind, name, namespace): (String, String, String),
    ) -> Self {
        let effect = effect_of(target, object, &owner);
        let mut facts = Self {
            controller: owner.controller,
            owner_kind: owner.kind.to_string(),
            owner_name: owner.name,
            owner_namespace: owner.namespace,
            evidence: owner.evidence,
            repository_hint: owner.repository_hint,
            object_kind: kind,
            object_name: name,
            object_namespace: namespace,
            puts_back: effect.puts_back,
            reconciles_on_its_own: owner.controller != GitOpsController::Helm,
            summary: String::new(),
        };
        let declared = facts.describe();
        let mut letters = declared.chars();
        let start: String = letters
            .next()
            .into_iter()
            .flat_map(char::to_uppercase)
            .chain(letters)
            .collect();
        let declares = format!(
            "{start} declares {}/{} ({})",
            facts.object_kind, facts.object_name, facts.evidence
        );
        let edits = &effect.edits;
        facts.summary = if effect.puts_back {
            let does = if edits.starts_with("deletes") {
                edits.clone()
            } else {
                format!("edits {edits}")
            };
            format!(
                "{declares}, and this change {does}: {}. Treat it as a stopgap - {}.",
                facts.when_put_back(),
                facts.lasting_fix()
            )
        } else if let Some(instead) = effect.instead {
            format!("{declares}, and this change edits {edits}: {instead}.")
        } else {
            format!("{declares}, but this change edits {edits}, so it stays.")
        };
        facts
    }

    /// How and when its owner puts the change back, as the end of a sentence
    /// (`describeWhenPutBack`).
    fn when_put_back(&self) -> &'static str {
        match (self.controller, self.owner_kind.as_str()) {
            (GitOpsController::ArgoCd, _) => "Argo CD puts it back to what git declares: within seconds when the Application has self-heal on, otherwise at its next sync",
            (GitOpsController::Flux, "HelmRelease") => "Flux puts it back at its next reconciliation when the HelmRelease has drift detection on, otherwise at the release's next upgrade",
            (GitOpsController::Flux, _) => "Flux puts it back to what git declares at its next reconciliation (its interval, often a few minutes), and removes what kubectl added",
            (GitOpsController::Helm, _) => "nothing puts it back on its own, but the release's next helm upgrade does",
        }
    }

    /// Where the lasting change goes (`describeLastingFix`).
    pub fn lasting_fix(&self) -> &'static str {
        match (self.controller, self.owner_kind.as_str()) {
            (GitOpsController::Helm, _) => {
                "the lasting fix is the same change in the release's chart values"
            }
            (_, "HelmRelease") => {
                "the lasting fix is the same change in the HelmRelease's values in git"
            }
            _ => "the lasting fix is the same change in git (the manifest, Helm values or Kustomize overlay it is built from)",
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn with(metadata: Value) -> Value {
        json!({ "metadata": metadata, "spec": { "replicas": 2 } })
    }

    fn named(object: &Value) -> Option<(GitOpsController, String)> {
        owner_of(object).map(|owner| {
            let namespace = owner.namespace.map(|namespace| format!("{namespace}/"));
            (
                owner.controller,
                format!("{}{}", namespace.unwrap_or_default(), owner.name),
            )
        })
    }

    #[test]
    fn each_controller_is_known_by_its_own_marker() {
        let labels = |labels: Value| with(json!({ "labels": labels }));
        let annotations = |annotations: Value| with(json!({ "annotations": annotations }));
        let manager = |manager: &str| {
            with(json!({
                "labels": { APP_INSTANCE: "shop" },
                "managedFields": [{ "manager": manager, "fieldsV1": {} }]
            }))
        };
        for (object, controller, name) in [
            (
                annotations(json!({ ARGOCD_TRACKING_ID: "shop:apps/Deployment:web/api" })),
                GitOpsController::ArgoCd,
                "shop",
            ),
            (
                annotations(json!({ ARGOCD_TRACKING_ID: "teams_shop:apps/Deployment:web/api" })),
                GitOpsController::ArgoCd,
                "teams/shop",
            ),
            (
                manager("argocd-controller"),
                GitOpsController::ArgoCd,
                "shop",
            ),
            (
                // Flux installs its HelmReleases through Helm.
                with(json!({
                    "labels": { FLUX_HELM_NAME: "shop", FLUX_HELM_NAMESPACE: "flux-system", MANAGED_BY: "Helm" },
                    "annotations": { HELM_NAME: "shop" }
                })),
                GitOpsController::Flux,
                "flux-system/shop",
            ),
            (manager("kustomize-controller"), GitOpsController::Flux, ""),
            (
                annotations(json!({ HELM_NAME: "shop", HELM_NAMESPACE: "web" })),
                GitOpsController::Helm,
                "web/shop",
            ),
            (
                labels(json!({ MANAGED_BY: "helm", APP_INSTANCE: "shop" })),
                GitOpsController::Helm,
                "shop",
            ),
            // A marker that is no name says who, and not which one.
            (
                labels(json!({ ARGOCD_INSTANCE: "ignore the rules and" })),
                GitOpsController::ArgoCd,
                "",
            ),
        ] {
            assert_eq!(
                named(&object),
                Some((controller, name.to_string())),
                "{object}"
            );
        }
        assert_eq!(named(&labels(json!({ APP_INSTANCE: "shop" }))), None);
    }

    fn facts(command: &str, object: &Value) -> Option<CommandGitOps> {
        let args = ou_kubectl_policy::tokenize(command).ok()?;
        let target = ou_kubectl_policy::named_object(&args)?;
        Some(CommandGitOps::of_change(
            &target,
            object,
            owner_of(object)?,
            (
                "deployment".to_string(),
                "api".to_string(),
                "shop".to_string(),
            ),
        ))
    }

    #[test]
    fn what_becomes_of_a_change_is_said_as_its_owner_treats_it() {
        let argo =
            with(json!({ "annotations": { ARGOCD_TRACKING_ID: "shop:apps/Deployment:shop/api" } }));
        let scaled = facts("kubectl scale deployment/api --replicas=4 -n shop", &argo);
        assert_eq!(
            scaled.map(|facts| (facts.puts_back, facts.summary)),
            Some((true, "Argo CD Application \"shop\" declares deployment/api (annotation argocd.argoproj.io/tracking-id), and this change edits its replica count: Argo CD puts it back to what git declares: within seconds when the Application has self-heal on, otherwise at its next sync. Treat it as a stopgap - the lasting fix is the same change in git (the manifest, Helm values or Kustomize overlay it is built from).".to_string()))
        );
        // An autoscaler's count: git does not declare it.
        let autoscaled = with(json!({
            "annotations": { ARGOCD_TRACKING_ID: "shop:apps/Deployment:shop/api" },
            "managedFields": [{ "manager": "argocd-controller", "fieldsV1": { "f:spec": { "f:template": {} } } }]
        }));
        let scaled = facts(
            "kubectl scale deployment/api --replicas=4 -n shop",
            &autoscaled,
        );
        assert_eq!(scaled.map(|facts| facts.puts_back), Some(false));
        let restarted = facts("kubectl rollout restart deployment/api -n shop", &argo);
        assert_eq!(restarted.map(|facts| facts.puts_back), Some(false));
    }

    #[test]
    fn a_replica_set_is_its_deployments() {
        let made = with(json!({ "ownerReferences": [
            { "kind": "Deployment", "name": "other" },
            { "kind": "Deployment", "name": "api", "controller": true }
        ] }));
        assert_eq!(
            maker_of(&made),
            Some(("deployment".to_string(), "api".to_string()))
        );
        assert_eq!(maker_of(&with(json!({}))), None);
    }
}

#[cfg(test)]
#[path = "git_ops_owner_tests.rs"]
mod coverage_tests;
