//! Whether code declares a cloud resource, as its tags say, and which connected repository
//! holds that code (Node's `CloudAiTargets.getManagedAsCode`,
//! `DeclaredCodeChange.readDeclaredCode`, `isDeclaredCodePath`, `isPathNamedAfter` and
//! `DeclaredCodeOwner.rank`/`getBest`).
//!
//! A change to a resource declared as code lasts only once the code says the same, so the
//! pull request that makes it goes to a repository connected to Code. Which one is worked out
//! from what can be read, strongest first:
//!
//! 1. a tag of the resource names the repository (teams tag what Terraform makes with its
//!    repository, and a URL in any tag counts as well);
//! 2. a file or folder of code of the right kind named after the resource or its
//!    CloudFormation stack ("stacks/web.yaml", "services/web/");
//! 3. code of the right kind at all: `.tf` files for Terraform, templates or `cdk.json` for
//!    CloudFormation, `.bicep` files for Bicep;
//! 4. the project's only repository AI can work in.
//!
//! Each repository is read by its file tree alone, at most [`MAX_PROBED_REPOSITORIES`] of
//! them. A person confirms the repository before anything is opened, and may pick another.

use crate::js;
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::future::Future;

/// The most repositories whose trees are read for one resource
/// (`DECLARED_CODE_MAX_PROBED_REPOSITORIES`).
pub const MAX_PROBED_REPOSITORIES: usize = 25;

/// How many of a repository's paths that named the resource are kept.
const MAX_MATCHED_PATHS: usize = 3;

/// The kinds of code a resource is declared by (`DeclaredCodeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclaredCodeKind {
    /// Terraform and OpenTofu: HCL.
    Terraform,
    /// CloudFormation templates, and the AWS CDK, which writes them.
    CloudFormation,
    /// Bicep.
    Bicep,
    /// Pulumi.
    Pulumi,
    /// Crossplane.
    Crossplane,
    /// Kubernetes GitOps declarations: Argo CD, Flux, Helm charts, Kustomize overlays,
    /// manifests.
    GitOps,
}

impl DeclaredCodeKind {
    /// The kind as the API writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Terraform => "terraform",
            Self::CloudFormation => "cloudformation",
            Self::Bicep => "bicep",
            Self::Pulumi => "pulumi",
            Self::Crossplane => "crossplane",
            Self::GitOps => "gitops",
        }
    }
}

/// The code a resource is declared by (`DeclaredCode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredCode {
    /// Its kind.
    pub kind: DeclaredCodeKind,
    /// How the resource's tags named it: "Terraform", "OpenTofu", "the AWS CDK".
    pub name: String,
    /// The CloudFormation stack that made the resource, or a GitOps declaration's quoted
    /// name, when its tags say.
    pub stack_name: Option<String>,
}

const CLOUDFORMATION_STACK_PREFIX: &str = "CloudFormation stack \"";

/// The tag CloudFormation, and with it the AWS CDK, puts on what a stack makes.
pub const CLOUDFORMATION_STACK_TAG: &str = "aws:cloudformation:stack-name";

/// Tags whose value names the tool that manages a resource.
const MANAGED_BY_TAGS: [&str; 10] = [
    "managed-by",
    "managed_by",
    "managedby",
    "provisioned-by",
    "provisioned_by",
    "provisionedby",
    "provisioner",
    "iac",
    "deployed-by",
    "deployedby",
];

/// What the value of such a tag may name, and what the tool is called.
const TOOLS: [(&str, &str); 7] = [
    ("terraform", "Terraform"),
    ("opentofu", "OpenTofu"),
    ("pulumi", "Pulumi"),
    ("cloudformation", "CloudFormation"),
    ("cdk", "the AWS CDK"),
    ("bicep", "Bicep"),
    ("crossplane", "Crossplane"),
];

/// The most characters of a stack's name that are shown.
const MAX_SHOWN_STACK_NAME_LENGTH: usize = 128;

/// The code that declares a resource, as its tags say (labels on Google Cloud), in the words
/// [`read_declared_code`] reads back: `CloudFormation stack "web"`, "Terraform", "the AWS CDK";
/// `None` when no tag names code (`CloudAiTargets.getManagedAsCode`).
///
/// The tag of a CloudFormation stack wins over any other. Of the others the first one counts, in
/// the order PostgreSQL keeps the keys of a `jsonb` object: shorter ones first, then by their
/// bytes. A value that is no text is given as an empty one.
pub fn managed_as_code<K: AsRef<str>, V: AsRef<str>>(
    tags: impl IntoIterator<Item = (K, V)>,
) -> Option<String> {
    let mut tags: Vec<(K, V)> = tags.into_iter().collect();
    tags.sort_by(|(a, _), (b, _)| {
        let (a, b) = (a.as_ref(), b.as_ref());
        a.len().cmp(&b.len()).then_with(|| a.cmp(b))
    });
    let mut tool = None;
    for (key, value) in &tags {
        let key = js::trim(key.as_ref()).to_lowercase();
        let value = value.as_ref();
        if key == CLOUDFORMATION_STACK_TAG {
            let name: String = value.chars().take(MAX_SHOWN_STACK_NAME_LENGTH).collect();
            return Some(format!("{CLOUDFORMATION_STACK_PREFIX}{name}\""));
        }
        tool = tool.or_else(|| tool_of(&key, value));
    }
    tool.map(str::to_string)
}

/// The tool that the tag `key`, in lower case, says a resource is managed with.
fn tool_of(key: &str, value: &str) -> Option<&'static str> {
    let value = value.to_lowercase();
    if key == "goog-terraform-provisioned"
        || key == "terraform"
        || key.starts_with("terraform:")
        || key.starts_with("tf:")
    {
        return (js::trim(&value) != "false").then_some("Terraform");
    }
    if key.starts_with("pulumi:") {
        return Some("Pulumi");
    }
    if !MANAGED_BY_TAGS.contains(&key) {
        return None;
    }
    TOOLS
        .iter()
        .find(|(word, _)| value.contains(word))
        .map(|(_, name)| *name)
}

/// The code a resource is declared by, from what its tags say manages it
/// ("CloudFormation stack \"web\"", "Terraform", "the AWS CDK", ...), or `None` for
/// anything else (`readDeclaredCode`).
pub fn read_declared_code(managed_as_code: Option<&str>) -> Option<DeclaredCode> {
    let text = js::trim(managed_as_code.unwrap_or_default());
    if text.is_empty() {
        return None;
    }
    if let Some(stack) = text
        .strip_prefix(CLOUDFORMATION_STACK_PREFIX)
        .and_then(|rest| rest.strip_suffix('"'))
    {
        let stack = js::trim(stack);
        return Some(DeclaredCode {
            kind: DeclaredCodeKind::CloudFormation,
            name: "CloudFormation".to_string(),
            stack_name: (!stack.is_empty()).then(|| stack.to_string()),
        });
    }
    let lowered = text.to_lowercase();
    const BY_WORD: [(&str, DeclaredCodeKind); 13] = [
        ("opentofu", DeclaredCodeKind::Terraform),
        ("terraform", DeclaredCodeKind::Terraform),
        ("cloudformation", DeclaredCodeKind::CloudFormation),
        ("aws cdk", DeclaredCodeKind::CloudFormation),
        ("bicep", DeclaredCodeKind::Bicep),
        ("pulumi", DeclaredCodeKind::Pulumi),
        ("crossplane", DeclaredCodeKind::Crossplane),
        ("argo cd", DeclaredCodeKind::GitOps),
        ("argocd", DeclaredCodeKind::GitOps),
        ("flux", DeclaredCodeKind::GitOps),
        ("helm", DeclaredCodeKind::GitOps),
        ("kustomize", DeclaredCodeKind::GitOps),
        ("gitops", DeclaredCodeKind::GitOps),
    ];
    let (_, kind) = BY_WORD.iter().find(|(word, _)| lowered.contains(word))?;
    // A GitOps declaration's name, in quotes (`text.match(/"([^"]+)"/)`).
    let quoted = (*kind == DeclaredCodeKind::GitOps)
        .then(|| {
            let (_, after) = text.split_once('"')?;
            let (name, _) = after.split_once('"')?;
            let name = js::trim(name);
            (!name.is_empty()).then(|| name.to_string())
        })
        .flatten();
    Some(DeclaredCode {
        kind: *kind,
        name: text.to_string(),
        stack_name: quoted,
    })
}

/// The last part of a path.
fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The folders a path is in, outermost first.
fn folders_of(path: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    parts
}

fn ends_with_any(path: &str, endings: &[&str]) -> bool {
    endings.iter().any(|ending| path.ends_with(ending))
}

/// The folders a CloudFormation template is kept in, by name.
const CLOUDFORMATION_FOLDERS: [&str; 4] = ["cloudformation", "cfn", "templates", "stacks"];

/// Folders that hold Kubernetes, GitOps, Helm or Kustomize declarations, and nothing else.
const GITOPS_FOLDERS: [&str; 18] = [
    "argocd",
    "argo-cd",
    "argo",
    "flux",
    "fluxcd",
    "flux-system",
    "gitops",
    "k8s",
    "kube",
    "kubernetes",
    "manifests",
    "charts",
    "helm",
    "helm-charts",
    "helmreleases",
    "kustomize",
    "overlays",
    "clusters",
];

/// CI and tooling folders whose YAML files are never Kubernetes GitOps manifests.
const NON_GITOPS_FOLDERS: [&str; 6] = [
    ".github",
    ".gitlab",
    ".circleci",
    ".buildkite",
    ".azure-pipelines",
    "node_modules",
];

/// Common YAML files that are not Kubernetes manifests.
const NON_GITOPS_YAML_NAMES: [&str; 14] = [
    "pnpm-lock.yaml",
    "pubspec.yaml",
    "swagger.yaml",
    "swagger.yml",
    "openapi.yaml",
    "openapi.yml",
    "mkdocs.yml",
    "mkdocs.yaml",
    "dependabot.yml",
    "dependabot.yaml",
    "codecov.yml",
    "codecov.yaml",
    ".pre-commit-config.yaml",
    ".pre-commit-config.yml",
];

/// Whether a lowercased path is a Kubernetes GitOps declaration (`isGitOpsManifestPath`).
fn is_gitops_manifest_path(path: &str, name: &str) -> bool {
    let folders = folders_of(path);
    if folders
        .iter()
        .any(|folder| NON_GITOPS_FOLDERS.contains(folder))
    {
        return false;
    }
    if name == "kustomization" {
        return true;
    }
    if !ends_with_any(path, &[".yaml", ".yml"]) {
        return false;
    }
    if NON_GITOPS_YAML_NAMES.contains(&name)
        || name.starts_with("docker-compose")
        || name.starts_with("compose.")
        || name.starts_with("compose-")
    {
        return false;
    }
    // Helm and Kustomize anchor files anywhere in the repository.
    let anchor = matches!(
        name,
        "chart.yaml"
            | "chart.yml"
            | "values.yaml"
            | "values.yml"
            | "kustomization.yaml"
            | "kustomization.yml"
            | "helmfile.yaml"
            | "helmfile.yml"
            | "helmrelease.yaml"
            | "helmrelease.yml"
    ) || name.starts_with("values-")
        || name.starts_with("values.")
        || name.starts_with("helmrelease-")
        || name.contains("-helmrelease.");
    if anchor {
        return true;
    }
    // Kubernetes workload manifests.
    let workload = matches!(
        name,
        "deployment.yaml"
            | "deployment.yml"
            | "statefulset.yaml"
            | "statefulset.yml"
            | "daemonset.yaml"
            | "daemonset.yml"
            | "cronjob.yaml"
            | "cronjob.yml"
            | "rollout.yaml"
            | "rollout.yml"
    ) || name.starts_with("deployment-")
        || name.contains("-deployment.")
        || name.starts_with("statefulset-")
        || name.contains("-statefulset.");
    if workload {
        return true;
    }
    // Any YAML file inside a folder that holds such declarations.
    folders.iter().any(|folder| GITOPS_FOLDERS.contains(folder))
}

/// Whether a file of a repository is code of this kind, by its path alone: repositories are
/// read by their trees, not their files' contents (`isDeclaredCodePath`).
pub fn is_declared_code_path(raw_path: &str, kind: DeclaredCodeKind) -> bool {
    let path = raw_path.to_lowercase();
    let name = base_name(&path);
    match kind {
        DeclaredCodeKind::Terraform => {
            ends_with_any(&path, &[".tf", ".tf.json", ".tofu", ".tofu.json"])
                || name == "terragrunt.hcl"
        }
        DeclaredCodeKind::CloudFormation => {
            if name == "cdk.json" {
                return true;
            }
            if !ends_with_any(&path, &[".yaml", ".yml", ".json", ".template"]) {
                return false;
            }
            name.starts_with("template.")
                || name.contains(".template.")
                || name.ends_with(".template")
                || name.contains("cloudformation")
                || name.contains("-stack.")
                || folders_of(&path)
                    .iter()
                    .any(|folder| CLOUDFORMATION_FOLDERS.contains(folder))
        }
        DeclaredCodeKind::Bicep => ends_with_any(&path, &[".bicep", ".bicepparam"]),
        DeclaredCodeKind::Pulumi => {
            name == "pulumi.yaml"
                || name == "pulumi.yml"
                || (name.starts_with("pulumi.") && ends_with_any(name, &[".yaml", ".yml"]))
        }
        DeclaredCodeKind::Crossplane => {
            path.contains("crossplane") && ends_with_any(&path, &[".yaml", ".yml"])
        }
        DeclaredCodeKind::GitOps => is_gitops_manifest_path(&path, name),
    }
}

/// Whether a path names this resource or stack: a folder or a file named after it
/// ("services/web/main.tf", "stacks/web.yaml", "web-service.tf") (`isPathNamedAfter`).
/// A name shorter than three letters names nothing.
pub fn is_path_named_after(raw_path: &str, raw_name: &str) -> bool {
    let name = js::trim(raw_name).to_lowercase();
    if js::length(&name) < 3 {
        return false;
    }
    raw_path.to_lowercase().split('/').any(|part| {
        if part == name {
            return true;
        }
        part.strip_prefix(name.as_str())
            .and_then(|rest| rest.chars().next())
            .is_some_and(|next| matches!(next, '.' | '-' | '_'))
    })
}

/// Why a repository is offered for a resource's code, strongest first
/// (`DeclaredCodeOwnerReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclaredCodeOwnerReason {
    /// A tag of the resource names the repository.
    NamedByTag,
    /// A file or folder of its code of the right kind is named after the resource or its
    /// stack.
    HasNamedFile,
    /// It holds code of the kind that declares the resource.
    HasCodeOfKind,
    /// It is the project's only repository AI can work in.
    OnlyRepository,
    /// Nothing says it is: a person may still choose it.
    NoEvidence,
}

impl DeclaredCodeOwnerReason {
    /// The reason as the API writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NamedByTag => "named-by-tag",
            Self::HasNamedFile => "has-named-file",
            Self::HasCodeOfKind => "has-code-of-kind",
            Self::OnlyRepository => "only-repository",
            Self::NoEvidence => "no-evidence",
        }
    }
}

/// A repository AI can work in, as the ranking reads it (`ResolvableRepository`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaringRepository {
    /// Its id.
    pub id: String,
    /// Its name in OneUptime.
    pub name: String,
    /// The organization or owner on its Git server, if known.
    pub organization_name: String,
    /// Its name on its Git server, if known.
    pub repository_name: String,
}

impl DeclaringRepository {
    /// "acme/infra", or the repository's own name (`getRepositoryFullName`).
    pub fn full_name(&self) -> String {
        repository_full_name(&self.name, &self.organization_name, &self.repository_name)
    }

    /// Its name on its Git server, or its name in OneUptime.
    fn short_name(&self) -> &str {
        if self.repository_name.is_empty() {
            &self.name
        } else {
            &self.repository_name
        }
    }
}

/// "acme/infra", or the repository's own name (`getRepositoryFullName`).
pub fn repository_full_name(name: &str, organization_name: &str, repository_name: &str) -> String {
    if !organization_name.is_empty() && !repository_name.is_empty() {
        format!("{organization_name}/{repository_name}")
    } else if !repository_name.is_empty() {
        repository_name.to_string()
    } else {
        name.to_string()
    }
}

/// A repository offered for a resource's code (`DeclaredCodeOwnerCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredCodeOwnerCandidate {
    /// The repository.
    pub repository: DeclaringRepository,
    /// Why it is offered.
    pub reason: DeclaredCodeOwnerReason,
    /// The paths that named the resource or its stack, at most a few.
    pub matched_paths: Vec<String>,
    /// How likely it is, the highest first.
    pub score: u32,
}

/// Tag keys that name the repository a resource's code is in, compared lowercased.
const REPOSITORY_TAG_KEYS: [&str; 28] = [
    "repository",
    "repo",
    "git-repo",
    "git_repo",
    "gitrepo",
    "git-repository",
    "git_repository",
    "source-repo",
    "source_repo",
    "source-repository",
    "source",
    "code-repository",
    "iac-repo",
    "iac-repository",
    "terraform-repo",
    "tf-repo",
    "github-repo",
    "github_repository",
    "gitlab-repo",
    "git-url",
    "git_url",
    "vcs-url",
    "argocd.argoproj.io/source-repo",
    "gitops.oneuptime.com/repository",
    "gitops-repo",
    "gitops_repo",
    "gitops.repo",
    "org.opencontainers.image.source",
];

/// Hosts whose URL in any tag names a repository.
const REPOSITORY_HOSTS: [&str; 5] = [
    "github.com/",
    "gitlab.com/",
    "bitbucket.org/",
    "dev.azure.com/",
    "codeberg.org/",
];

/// Words of a repository's name that say it holds infrastructure.
const INFRASTRUCTURE_NAME_WORDS: [&str; 31] = [
    "infra",
    "infrastructure",
    "terraform",
    "tf",
    "iac",
    "cloudformation",
    "cfn",
    "cdk",
    "bicep",
    "pulumi",
    "platform",
    "ops",
    "deploy",
    "deployment",
    "deployments",
    "gitops",
    "k8s",
    "kubernetes",
    "kube",
    "helm",
    "chart",
    "charts",
    "manifests",
    "manifest",
    "argo",
    "argocd",
    "flux",
    "fluxcd",
    "kustomize",
    "cluster",
    "clusters",
];

/// A tag's value as a repository's "organization/name", lowercased, or "" (`readRepositoryPath`).
fn read_repository_path(value: &str) -> String {
    let mut text = js::trim(value).to_lowercase();
    for prefix in ["https://", "http://", "ssh://", "git@"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.to_string();
        }
    }
    // git@github.com:acme/infra.git
    let mut text = text.replace(':', "/");
    if let Some(rest) = text.strip_suffix(".git") {
        text = rest.to_string();
    }
    while let Some(rest) = text.strip_suffix('/') {
        text = rest.to_string();
    }
    text
}

/// Whether a tag names this repository, by its "organization/name" or its name
/// (`isNamedByTags`).
fn is_named_by_tags(repository: &DeclaringRepository, tags: &Map<String, Value>) -> bool {
    let full_name = repository.full_name().to_lowercase();
    let name = repository.short_name().to_lowercase();
    tags.iter().any(|(key, value)| {
        let Some(value) = value.as_str().filter(|value| !js::trim(value).is_empty()) else {
            return false;
        };
        let path = read_repository_path(value);
        let is_repository_key =
            REPOSITORY_TAG_KEYS.contains(&js::trim(key).to_lowercase().as_str());
        let is_repository_url = REPOSITORY_HOSTS.iter().any(|host| path.contains(host));
        if !is_repository_key && !is_repository_url {
            return false;
        }
        if full_name.contains('/')
            && (path == full_name || path.ends_with(&format!("/{full_name}")))
        {
            return true;
        }
        // A bare name only from a key that is for repositories.
        is_repository_key && !name.is_empty() && path == name
    })
}

/// Whether the repository's name says it holds infrastructure (`isInfrastructureName`).
fn is_infrastructure_name(repository: &DeclaringRepository) -> bool {
    repository
        .short_name()
        .to_lowercase()
        .split(['-', '.', '_'])
        .any(|word| INFRASTRUCTURE_NAME_WORDS.contains(&word))
}

/// The order `localeCompare` gives two names here: punctuation before digits and letters,
/// letters case aside; of names equal so, the one whose first letter of another case is
/// lowercase first.
fn locale_order(left: &str, right: &str) -> Ordering {
    let key = |text: &str| -> Vec<(bool, Vec<char>)> {
        text.chars()
            .map(|c| (c.is_alphanumeric(), c.to_lowercase().collect()))
            .collect()
    };
    let cases = |text: &str| -> Vec<bool> {
        text.chars()
            .filter(|c| c.is_alphabetic())
            .map(char::is_uppercase)
            .collect()
    };
    key(left)
        .cmp(&key(right))
        .then_with(|| cases(left).cmp(&cases(right)))
}

/// What a resource is known by, as the ranking reads it.
#[derive(Debug, Clone, Copy)]
pub struct DeclaredResource<'a> {
    /// Its name.
    pub name: &'a str,
    /// Its tags.
    pub tags: &'a Map<String, Value>,
    /// Other names it goes by.
    pub additional_names: &'a [String],
}

/// Every repository, ranked for `resource` (`DeclaredCodeOwner.rank`): the strongest evidence
/// first, then a name that says infrastructure, then by name. `tree_paths` reads one
/// repository's paths; a tree that cannot be read counts as no evidence. Only the first
/// [`MAX_PROBED_REPOSITORIES`], likeliest first, are read.
pub async fn rank<F, Fut>(
    declared: &DeclaredCode,
    resource: DeclaredResource<'_>,
    repositories: &[DeclaringRepository],
    tree_paths: F,
) -> Vec<DeclaredCodeOwnerCandidate>
where
    F: Fn(&DeclaringRepository) -> Fut,
    Fut: Future<Output = Result<Vec<String>, String>>,
{
    let mut names: Vec<String> = Vec::new();
    for name in [
        declared.stack_name.as_deref().unwrap_or_default(),
        resource.name,
    ]
    .into_iter()
    .chain(resource.additional_names.iter().map(String::as_str))
    {
        let name = js::trim(name).to_string();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }

    // The likeliest first, so the probing limit leaves out the least likely.
    let mut ordered: Vec<&DeclaringRepository> = repositories.iter().collect();
    ordered.sort_by(|left, right| {
        is_infrastructure_name(right)
            .cmp(&is_infrastructure_name(left))
            .then_with(|| locale_order(&left.full_name(), &right.full_name()))
    });

    let mut candidates: Vec<DeclaredCodeOwnerCandidate> = Vec::new();
    for (index, repository) in ordered.into_iter().enumerate() {
        let name_bonus = if is_infrastructure_name(repository) {
            5
        } else {
            0
        };
        if is_named_by_tags(repository, resource.tags) {
            candidates.push(DeclaredCodeOwnerCandidate {
                repository: repository.clone(),
                reason: DeclaredCodeOwnerReason::NamedByTag,
                matched_paths: Vec::new(),
                score: 100 + name_bonus,
            });
            continue;
        }
        let paths = if index < MAX_PROBED_REPOSITORIES {
            match tree_paths(repository).await {
                Ok(paths) => paths,
                Err(error) => {
                    tracing::debug!(
                        "DeclaredCodeOwner: the tree of repository {} could not be read: {error}",
                        repository.id
                    );
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        let code_paths: Vec<&String> = paths
            .iter()
            .filter(|path| is_declared_code_path(path, declared.kind))
            .collect();
        let matched_paths: Vec<String> = code_paths
            .iter()
            .filter(|path| names.iter().any(|name| is_path_named_after(path, name)))
            .map(|path| (*path).clone())
            .collect();
        let (reason, matched_paths, score) = if !matched_paths.is_empty() {
            (
                DeclaredCodeOwnerReason::HasNamedFile,
                matched_paths.into_iter().take(MAX_MATCHED_PATHS).collect(),
                60 + name_bonus,
            )
        } else if !code_paths.is_empty() {
            (
                DeclaredCodeOwnerReason::HasCodeOfKind,
                Vec::new(),
                40 + name_bonus,
            )
        } else {
            (DeclaredCodeOwnerReason::NoEvidence, Vec::new(), name_bonus)
        };
        candidates.push(DeclaredCodeOwnerCandidate {
            repository: repository.clone(),
            reason,
            matched_paths,
            score,
        });
    }

    // The only repository: as likely as code of the right kind, when nothing says more.
    if let [only] = candidates.as_mut_slice() {
        if only.reason == DeclaredCodeOwnerReason::NoEvidence {
            only.reason = DeclaredCodeOwnerReason::OnlyRepository;
            only.score = 20;
        }
    }

    candidates.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| locale_order(&left.repository.full_name(), &right.repository.full_name()))
    });
    candidates
}

/// The best candidate: one with evidence, never a repository nothing points to (`getBest`).
pub fn best(candidates: &[DeclaredCodeOwnerCandidate]) -> Option<&DeclaredCodeOwnerCandidate> {
    candidates
        .first()
        .filter(|first| first.reason != DeclaredCodeOwnerReason::NoEvidence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    fn repository(id: &str, organization: &str, name: &str) -> DeclaringRepository {
        DeclaringRepository {
            id: id.to_string(),
            name: name.to_string(),
            organization_name: organization.to_string(),
            repository_name: name.to_string(),
        }
    }

    fn tags(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    /// Ranks `repositories` for a resource named `name` with `tags`, each repository's tree
    /// read from `trees` (one not there cannot be read).
    async fn ranked(
        declared: &DeclaredCode,
        name: &str,
        tags: &Map<String, Value>,
        repositories: &[DeclaringRepository],
        trees: &HashMap<&str, Vec<&str>>,
    ) -> Vec<(String, DeclaredCodeOwnerReason, Vec<String>, u32)> {
        rank(
            declared,
            DeclaredResource {
                name,
                tags,
                additional_names: &[],
            },
            repositories,
            |repository| {
                let tree = trees
                    .get(repository.id.as_str())
                    .map(|paths| paths.iter().map(|path| (*path).to_string()).collect());
                async move { tree.ok_or_else(|| "unreadable".to_string()) }
            },
        )
        .await
        .into_iter()
        .map(|candidate| {
            (
                candidate.repository.full_name(),
                candidate.reason,
                candidate.matched_paths,
                candidate.score,
            )
        })
        .collect()
    }

    #[test]
    fn the_code_that_declares_a_resource_is_read_from_its_tags() {
        let stack = "CloudFormation stack \"web-prod\"";
        for (tags, code) in [
            (
                vec![("aws:cloudformation:stack-name", "web-prod")],
                Some(stack),
            ),
            // What Google's Terraform provider labels, and what teams tag themselves.
            (
                vec![("goog-terraform-provisioned", "true")],
                Some("Terraform"),
            ),
            (vec![("Terraform", "yes")], Some("Terraform")),
            (vec![(" terraform ", "")], Some("Terraform")),
            (vec![("terraform:workspace", "prod")], Some("Terraform")),
            (vec![("tf:module", "network")], Some("Terraform")),
            (vec![("terraform", " False ")], None),
            (vec![("goog-terraform-provisioned", "false")], None),
            (vec![("pulumi:project", "core")], Some("Pulumi")),
            // Each tag that names the tool.
            (vec![("managed-by", "terraform")], Some("Terraform")),
            (vec![("managed_by", "terraform")], Some("Terraform")),
            (vec![("ManagedBy", "terraform-cloud")], Some("Terraform")),
            (vec![("provisioned-by", "terraform")], Some("Terraform")),
            (vec![("provisioned_by", "terraform")], Some("Terraform")),
            (vec![("provisionedBy", "terraform")], Some("Terraform")),
            (vec![("provisioner", "terraform")], Some("Terraform")),
            (vec![("IaC", "terraform")], Some("Terraform")),
            (vec![("deployed-by", "terraform")], Some("Terraform")),
            (vec![("deployedby", "terraform")], Some("Terraform")),
            // Each tool.
            (vec![("managed-by", "OpenTofu 1.8")], Some("OpenTofu")),
            (vec![("iac", "Pulumi")], Some("Pulumi")),
            (
                vec![("managed-by", "CloudFormation")],
                Some("CloudFormation"),
            ),
            (vec![("deployed-by", "cdk")], Some("the AWS CDK")),
            (vec![("provisioner", "bicep")], Some("Bicep")),
            (vec![("provisioned-by", "crossplane")], Some("Crossplane")),
            // Nothing that names code.
            (vec![], None),
            (vec![("managed-by", "people")], None),
            (vec![("managed-by", "")], None),
            (vec![("team", "terraform")], None),
            (vec![("name", "terraform-state")], None),
        ] {
            assert_eq!(managed_as_code(tags.clone()).as_deref(), code, "{tags:?}");
            assert_eq!(read_declared_code(code).is_some(), code.is_some());
        }
    }

    #[test]
    fn a_stack_wins_over_a_tag_that_names_a_tool_and_of_two_tools_the_first_counts() {
        let stack = [
            ("iac", "terraform"),
            ("AWS:CloudFormation:Stack-Name", "web"),
            ("aws:cloudformation:stack-id", "arn:aws:cloudformation:1"),
        ];
        assert_eq!(
            managed_as_code(stack).as_deref(),
            Some("CloudFormation stack \"web\"")
        );
        // The shorter key comes first, as PostgreSQL keeps them, however they are given.
        for tags in [
            [("managed-by", "pulumi"), ("iac", "bicep")],
            [("iac", "bicep"), ("managed-by", "pulumi")],
        ] {
            assert_eq!(managed_as_code(tags).as_deref(), Some("Bicep"));
        }
        // One that names none leaves it to the next.
        assert_eq!(
            managed_as_code([("iac", "yes"), ("managed-by", "pulumi")]).as_deref(),
            Some("Pulumi")
        );
        assert_eq!(
            managed_as_code([("aws:cloudformation:stack-name", "w".repeat(200))]),
            Some(format!("CloudFormation stack \"{}\"", "w".repeat(128)))
        );
    }

    #[test]
    fn what_manages_a_resource_is_read_as_the_code_that_declares_it() {
        assert_eq!(
            read_declared_code(Some(" CloudFormation stack \"web\" ")),
            Some(DeclaredCode {
                kind: DeclaredCodeKind::CloudFormation,
                name: "CloudFormation".to_string(),
                stack_name: Some("web".to_string()),
            })
        );
        assert_eq!(
            read_declared_code(Some("CloudFormation stack \" \"")).map(|code| code.stack_name),
            Some(None)
        );
        for (managed_as, kind) in [
            ("Terraform", DeclaredCodeKind::Terraform),
            ("OpenTofu", DeclaredCodeKind::Terraform),
            ("the AWS CDK", DeclaredCodeKind::CloudFormation),
            ("Bicep", DeclaredCodeKind::Bicep),
            ("Pulumi", DeclaredCodeKind::Pulumi),
            ("Crossplane", DeclaredCodeKind::Crossplane),
            ("Helm", DeclaredCodeKind::GitOps),
        ] {
            assert_eq!(
                read_declared_code(Some(managed_as)).map(|code| (code.kind, code.name)),
                Some((kind, managed_as.to_string())),
                "{managed_as}"
            );
        }
        assert_eq!(
            read_declared_code(Some("Argo CD application \"shop\""))
                .and_then(|code| code.stack_name),
            Some("shop".to_string())
        );
        assert_eq!(read_declared_code(Some("Ansible")), None);
        assert_eq!(read_declared_code(Some("  ")), None);
        assert_eq!(read_declared_code(None), None);
    }

    #[test]
    fn a_path_is_code_of_a_kind_by_its_name_and_folders() {
        for (path, kind, is) in [
            ("infra/main.tf", DeclaredCodeKind::Terraform, true),
            (
                "live/prod/terragrunt.hcl",
                DeclaredCodeKind::Terraform,
                true,
            ),
            ("modules/web.tofu.json", DeclaredCodeKind::Terraform, true),
            ("README.md", DeclaredCodeKind::Terraform, false),
            ("cdk.json", DeclaredCodeKind::CloudFormation, true),
            ("stacks/web.yaml", DeclaredCodeKind::CloudFormation, true),
            ("web.template", DeclaredCodeKind::CloudFormation, true),
            ("api-stack.yml", DeclaredCodeKind::CloudFormation, true),
            ("config/app.yaml", DeclaredCodeKind::CloudFormation, false),
            ("main.bicep", DeclaredCodeKind::Bicep, true),
            ("Pulumi.prod.yaml", DeclaredCodeKind::Pulumi, true),
            ("crossplane/db.yaml", DeclaredCodeKind::Crossplane, true),
            (
                "charts/web/values-prod.yaml",
                DeclaredCodeKind::GitOps,
                true,
            ),
            ("apps/web/deployment.yaml", DeclaredCodeKind::GitOps, true),
            ("k8s/web/service.yaml", DeclaredCodeKind::GitOps, true),
            ("base/kustomization", DeclaredCodeKind::GitOps, true),
            (
                ".github/workflows/deploy.yaml",
                DeclaredCodeKind::GitOps,
                false,
            ),
            ("docker-compose.yml", DeclaredCodeKind::GitOps, false),
            ("config/app.yaml", DeclaredCodeKind::GitOps, false),
        ] {
            assert_eq!(is_declared_code_path(path, kind), is, "{path} {kind:?}");
        }
    }

    #[test]
    fn a_path_is_named_after_a_resource_by_a_folder_or_a_file() {
        for (path, name, is) in [
            ("services/web/main.tf", "web", true),
            ("stacks/Web.yaml", "web", true),
            ("web-service.tf", "web", true),
            ("web_service.tf", " WEB ", true),
            ("webapp.tf", "web", false),
            ("db/main.tf", "db", false),
        ] {
            assert_eq!(is_path_named_after(path, name), is, "{path} {name}");
        }
    }

    #[tokio::test]
    async fn repositories_are_ranked_by_what_points_to_them() -> Result<(), String> {
        let terraform = read_declared_code(Some("Terraform")).ok_or("Terraform is code")?;
        let repositories = [
            repository("1", "acme", "shop"),
            repository("2", "acme", "infra"),
            repository("3", "acme", "platform-tf"),
            repository("4", "acme", "docs"),
        ];
        let trees: HashMap<&str, Vec<&str>> = HashMap::from([
            ("1", vec!["src/main.rs"]),
            ("2", vec!["web/main.tf", "db/main.tf", "README.md"]),
            ("3", vec!["modules/network.tf"]),
        ]);
        let tagged = tags(json!({"Repository": "https://github.com/acme/shop.git"}));
        assert_eq!(
            ranked(&terraform, "web", &tagged, &repositories, &trees).await,
            vec![
                (
                    "acme/shop".to_string(),
                    DeclaredCodeOwnerReason::NamedByTag,
                    vec![],
                    100
                ),
                (
                    "acme/infra".to_string(),
                    DeclaredCodeOwnerReason::HasNamedFile,
                    vec!["web/main.tf".to_string()],
                    65
                ),
                (
                    "acme/platform-tf".to_string(),
                    DeclaredCodeOwnerReason::HasCodeOfKind,
                    vec![],
                    45
                ),
                // Its tree could not be read: no evidence.
                (
                    "acme/docs".to_string(),
                    DeclaredCodeOwnerReason::NoEvidence,
                    vec![],
                    0
                ),
            ]
        );
        // A bare name names a repository only under a key that is for repositories.
        let named = tags(json!({"repo": "SHOP", "team": "infra"}));
        let found = ranked(&terraform, "nothing", &named, &repositories, &trees).await;
        assert_eq!(
            found
                .first()
                .map(|candidate| (candidate.0.as_str(), candidate.1)),
            Some(("acme/shop", DeclaredCodeOwnerReason::NamedByTag))
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_only_repository_is_offered_and_one_nothing_points_to_is_never_the_best(
    ) -> Result<(), String> {
        let bicep = read_declared_code(Some("Bicep")).ok_or("Bicep is code")?;
        let only = [repository("1", "", "app")];
        let none = tags(json!({}));
        let trees: HashMap<&str, Vec<&str>> = HashMap::from([("1", vec!["src/app.ts"])]);
        let candidates = rank(
            &bicep,
            DeclaredResource {
                name: "web",
                tags: &none,
                additional_names: &[],
            },
            &only,
            |_| async { Ok(vec!["src/app.ts".to_string()]) },
        )
        .await;
        assert_eq!(
            best(&candidates).map(|candidate| (candidate.reason, candidate.score)),
            Some((DeclaredCodeOwnerReason::OnlyRepository, 20))
        );
        let two = [repository("1", "", "app"), repository("2", "", "site")];
        let found = ranked(&bicep, "web", &none, &two, &trees).await;
        assert!(found
            .iter()
            .all(|candidate| candidate.1 == DeclaredCodeOwnerReason::NoEvidence));
        let candidates = rank(
            &bicep,
            DeclaredResource {
                name: "web",
                tags: &none,
                additional_names: &[],
            },
            &two,
            |_| async { Ok(Vec::new()) },
        )
        .await;
        assert_eq!(best(&candidates), None);
        Ok(())
    }

    #[test]
    fn a_full_name_is_the_organization_and_the_repository() {
        assert_eq!(repository_full_name("Shop", "acme", "shop"), "acme/shop");
        assert_eq!(repository_full_name("Shop", "", "shop"), "shop");
        assert_eq!(repository_full_name("Shop", "acme", ""), "Shop");
    }
}
