//! Deterministic Crossplane Upjet v2 provider code generator (`Crossplane/provider-oneuptime`),
//! `config/zz_references.go`, `config/zz_server_owned.go`, pinned `go.mod`, 10-step Upjet
//! build pipeline manifest, and Upjet minor-locked pin checker (`#13757`).

use crate::files::{read_directory, FilesError, GeneratedFiles};
use crate::terraform::{discover_terraform_models, TerraformCodegenError, TERRAFORM_GO_MODULE};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use thiserror::Error;

/// Go module path for the generated Crossplane provider.
pub const CROSSPLANE_GO_MODULE: &str = "github.com/oneuptime/crossplane-provider-oneuptime";

/// Pinned Go toolchain version written into `go.mod`.
pub const CROSSPLANE_GO_VERSION: &str = "1.26.8";

/// Pinned Upjet v2 module path.
pub const UPJET_MODULE: &str = "github.com/crossplane/upjet/v2";

/// Pinned Upjet v2 release version.
pub const UPJET_VERSION: &str = "v2.5.1";

/// Pinned `k8s.io/*` minor-locked replacement version.
pub const K8S_PIN_VERSION: &str = "v0.35.10";

/// Modules that move strictly with Upjet's required minor version.
pub const MOVES_WITH_UPJET: &[&str] = &[
    "github.com/crossplane/crossplane-runtime/v2",
    "sigs.k8s.io/controller-runtime",
    "k8s.io/api",
    "k8s.io/apimachinery",
    "k8s.io/client-go",
];

/// Pinned `tool (...)` block binaries required by the Upjet generation pipeline.
pub const UPJET_PINNED_TOOLS: &[(&str, &str)] = &[
    (
        "github.com/crossplane/crossplane-tools/cmd/angryjet",
        "v0.0.0-20260101000000-000000000001",
    ),
    ("github.com/crossplane/upjet/v2/cmd/scraper", UPJET_VERSION),
    ("golang.org/x/tools/cmd/goimports", "v0.30.0"),
    ("sigs.k8s.io/controller-tools/cmd/controller-gen", "v0.17.2"),
];

/// All 10 deterministic Upjet Go pipeline steps (`CGO_ENABLED=0`, `bin/` prepended to `PATH`).
pub const UPJET_PIPELINE_STEPS: &[(&str, &str)] = &[
    ("tidy-initial", "go mod tidy -e"),
    ("build-tools", "go build -o bin/ tool"),
    ("dump-schema", "go run -trimpath ./cmd/schema config/schema.json"),
    (
        "scrape-docs",
        "bin/scraper -n oneuptime/oneuptime -r <tf_docs_resources> -o config/provider-metadata.yaml",
    ),
    ("generate-apis", "go run -trimpath ./cmd/generator ."),
    (
        "controller-gen",
        "../bin/controller-gen object:headerFile=../hack/boilerplate.go.txt paths=./... crd:allowDangerousTypes=true,crdVersions=v1 output:artifacts:config=../package/crds",
    ),
    (
        "angryjet",
        "../bin/angryjet generate-methodsets --header-file=../hack/boilerplate.go.txt ./...",
    ),
    ("gofmt-config", "gofmt -w config"),
    ("tidy-final", "go mod tidy"),
    (
        "build-provider",
        "go build -trimpath -ldflags \"-X github.com/oneuptime/crossplane-provider-oneuptime/internal/version.Version=v<version>\" -o bin/provider ./cmd/provider",
    ),
];

/// Errors arising during Crossplane provider codegen or pin checking.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CrossplaneCodegenError {
    /// Upstream Terraform model discovery failed.
    #[error(transparent)]
    Terraform(#[from] TerraformCodegenError),
    /// Filesystem I/O error.
    #[error("I/O error writing Crossplane provider: {0}")]
    Io(String),
}

/// Configuration for generating `Crossplane/provider-oneuptime`.
#[derive(Debug, Clone)]
pub struct CrossplaneGenerateOptions {
    /// Release version string (e.g. `"18.8.0"`).
    pub version: String,
    /// Relative path from Crossplane output dir to generated Terraform provider (`replace` directive).
    pub terraform_provider_rel_path: String,
    /// Optional explicit Terraform name overrides.
    pub name_overrides: BTreeMap<String, String>,
}

impl Default for CrossplaneGenerateOptions {
    fn default() -> Self {
        Self {
            version: "18.8.0".to_string(),
            terraform_provider_rel_path: "../../Terraform/terraform-provider-oneuptime".to_string(),
            name_overrides: BTreeMap::new(),
        }
    }
}

/// Deterministic generated Crossplane provider file tree (`relative_path -> UTF-8 content`).
#[derive(Debug, Clone)]
pub struct GeneratedCrossplaneProvider {
    /// Sorted map of relative file paths to contents.
    pub files: BTreeMap<String, String>,
    /// Number of resources with generated Crossplane references (`zz_references.go`).
    pub reference_resource_count: usize,
    /// Number of resources with server-owned metadata (`zz_server_owned.go`).
    pub server_owned_resource_count: usize,
}

impl GeneratedCrossplaneProvider {
    /// The provider's file tree: the hand-written files under `static_files_dir` (if given and
    /// present), with the generated files over them.
    pub fn file_tree(
        &self,
        static_files_dir: Option<&Path>,
    ) -> Result<GeneratedFiles, CrossplaneCodegenError> {
        let mut tree = static_files_dir
            .map(read_directory)
            .transpose()?
            .unwrap_or_default();
        for (path, content) in &self.files {
            tree.insert(path.clone(), content.clone());
        }
        Ok(tree)
    }

    /// Writes all generated files deterministically to `output_dir`, copying any `static_files_dir`
    /// contents first (a generated file wins over a static one of the same path).
    pub fn write_to_dir(
        &self,
        output_dir: &Path,
        static_files_dir: Option<&Path>,
    ) -> Result<(), CrossplaneCodegenError> {
        self.file_tree(static_files_dir)?.write_to(output_dir)?;
        Ok(())
    }
}

impl From<FilesError> for CrossplaneCodegenError {
    fn from(error: FilesError) -> Self {
        Self::Io(error.to_string())
    }
}

/// Generates deterministic Crossplane Upjet v2 source files (`go.mod`, `config/zz_references.go`,
/// `config/zz_server_owned.go`, `VERSION`) directly from an OpenAPI specification.
pub fn generate_crossplane_provider(
    openapi_doc: &serde_json::Value,
    options: &CrossplaneGenerateOptions,
) -> Result<GeneratedCrossplaneProvider, CrossplaneCodegenError> {
    let models = discover_terraform_models(openapi_doc, &options.name_overrides)?;

    // Map managed table_name -> full Terraform resource type (`oneuptime_<tf_name>`)
    let managed_table_to_tf: BTreeMap<String, String> = models
        .iter()
        .filter(|m| m.has_resource)
        .map(|m| (m.table_name.clone(), format!("oneuptime_{}", m.tf_name)))
        .collect();

    let mut references: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut server_owned: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut shared_update_only: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for model in models.iter().filter(|m| m.has_resource) {
        let res_type = format!("oneuptime_{}", model.tf_name);
        for attr in &model.attributes {
            // Settable relation targeting a managed Terraform resource -> Crossplane Ref/Selector
            if attr.optional || attr.required {
                if let Some(ref target_table) = attr.relation_target_table {
                    if let Some(target_tf) = managed_table_to_tf.get(target_table) {
                        references
                            .entry(res_type.clone())
                            .or_default()
                            .insert(attr.tf_name.clone(), target_tf.clone());
                    }
                }
            }
            if let Some(ref mode) = attr.server_owned {
                server_owned
                    .entry(res_type.clone())
                    .or_default()
                    .insert(attr.tf_name.clone(), mode.clone());
            }
            if attr.shared_update_only {
                shared_update_only
                    .entry(res_type.clone())
                    .or_default()
                    .insert(attr.tf_name.clone());
            }
        }
    }

    let mut files = BTreeMap::new();
    files.insert("go.mod".to_string(), render_crossplane_go_mod(options));
    files.insert(
        "config/zz_references.go".to_string(),
        render_zz_references_go(&references),
    );
    files.insert(
        "config/zz_server_owned.go".to_string(),
        render_zz_server_owned_go(&server_owned, &shared_update_only),
    );
    files.insert(
        "VERSION".to_string(),
        format!(
            "{}\n# Written from the root VERSION file.\n",
            options.version
        ),
    );

    Ok(GeneratedCrossplaneProvider {
        files,
        reference_resource_count: references.len(),
        server_owned_resource_count: server_owned.len(),
    })
}

fn render_crossplane_go_mod(options: &CrossplaneGenerateOptions) -> String {
    let mut out = format!(
        "module {CROSSPLANE_GO_MODULE}\n\ngo {CROSSPLANE_GO_VERSION}\n\nrequire (\n\t{UPJET_MODULE} {UPJET_VERSION}\n\t{TERRAFORM_GO_MODULE} v0.0.0\n"
    );
    for &m in MOVES_WITH_UPJET {
        let ver = if m.starts_with("k8s.io/") {
            K8S_PIN_VERSION
        } else {
            "v2.0.0"
        };
        out.push_str(&format!("\t{m} {ver}\n"));
    }
    out.push_str(")\n\ntool (\n");
    for &(tool_pkg, _ver) in UPJET_PINNED_TOOLS {
        out.push_str(&format!("\t{tool_pkg}\n"));
    }
    out.push_str(")\n\nreplace (\n");
    out.push_str(&format!(
        "\t{TERRAFORM_GO_MODULE} => {}\n",
        options.terraform_provider_rel_path
    ));
    for k8s_mod in ["k8s.io/api", "k8s.io/apimachinery", "k8s.io/client-go"] {
        out.push_str(&format!("\t{k8s_mod} => {k8s_mod} {K8S_PIN_VERSION}\n"));
    }
    out.push_str(")\n");
    out
}

fn render_zz_references_go(refs: &BTreeMap<String, BTreeMap<String, String>>) -> String {
    let mut out = String::from(
        "// Code generated by ou-codegen; DO NOT EDIT.\npackage config\n\n// generatedReferences maps Terraform resource types to relation attributes targeting managed resources.\nvar generatedReferences = map[string]map[string]string{\n",
    );
    for (res, fields) in refs {
        out.push_str(&format!("\t\"{res}\": {{\n"));
        for (attr, target) in fields {
            out.push_str(&format!("\t\t\"{attr}\": \"{target}\",\n"));
        }
        out.push_str("\t},\n");
    }
    out.push_str("}\n");
    out
}

fn render_zz_server_owned_go(
    server_owned: &BTreeMap<String, BTreeMap<String, String>>,
    shared_update_only: &BTreeMap<String, BTreeSet<String>>,
) -> String {
    let mut out = String::from(
        "// Code generated by ou-codegen; DO NOT EDIT.\npackage config\n\n// generatedServerOwned maps Terraform resource types to server-owned field modes.\nvar generatedServerOwned = map[string]map[string]string{\n",
    );
    for (res, fields) in server_owned {
        out.push_str(&format!("\t\"{res}\": {{\n"));
        for (attr, mode) in fields {
            out.push_str(&format!("\t\t\"{attr}\": \"{mode}\",\n"));
        }
        out.push_str("\t},\n");
    }
    out.push_str("}\n\n// generatedSharedUpdateOnly lists shared server-owned fields absent from Create schemas.\nvar generatedSharedUpdateOnly = map[string][]string{\n");
    for (res, fields) in shared_update_only {
        out.push_str(&format!("\t\"{res}\": {{\n"));
        for attr in fields {
            out.push_str(&format!("\t\t\"{attr}\",\n"));
        }
        out.push_str("\t},\n");
    }
    out.push_str("}\n");
    out
}

// ============================================================================
// Upjet Minor-Locked Dependency Pin Checker (`ou_codegen::crossplane::pins`)
// ============================================================================

/// Parsed Go semantic version `(major, minor, patch)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SemVer {
    /// Major version.
    pub major: u64,
    /// Minor version.
    pub minor: u64,
    /// Patch version.
    pub patch: u64,
}

impl SemVer {
    /// Parses a stable `vX.Y.Z` tag (rejecting pre-releases like `-rc.1` or `+incompatible`).
    pub fn parse_stable(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().strip_prefix('v')?;
        if trimmed.contains('-') || trimmed.contains('+') {
            return None;
        }
        let mut parts = trimmed.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    /// Formats back as `vX.Y.Z`.
    pub fn to_tag(self) -> String {
        format!("v{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Parses `module -> version` entries from a `go.mod` `require` block.
pub fn parse_go_mod_requires(go_mod_text: &str) -> BTreeMap<String, String> {
    let mut requires = BTreeMap::new();
    let mut in_require = false;
    for raw_line in go_mod_text.lines() {
        let line = raw_line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line == "require (" {
            in_require = true;
            continue;
        }
        if in_require && line == ")" {
            in_require = false;
            continue;
        }
        if let Some(rest) = line.strip_prefix("require ") {
            let mut parts = rest.split_whitespace();
            if let (Some(m), Some(v)) = (parts.next(), parts.next()) {
                requires.insert(m.to_string(), v.to_string());
            }
            continue;
        }
        if in_require {
            let mut parts = line.split_whitespace();
            if let (Some(m), Some(v)) = (parts.next(), parts.next()) {
                requires.insert(m.to_string(), v.to_string());
            }
        }
    }
    requires
}

/// Selects the newest stable release from `versions`, optionally locking to `(major, minor)`.
pub fn newest_compatible_release(
    versions: &[String],
    locked_major_minor: Option<(u64, u64)>,
) -> Option<String> {
    newest_compatible(versions, locked_major_minor).map(SemVer::to_tag)
}

fn newest_compatible(
    versions: &[String],
    locked_major_minor: Option<(u64, u64)>,
) -> Option<SemVer> {
    versions
        .iter()
        .filter_map(|v| SemVer::parse_stable(v))
        .filter(|sv| locked_major_minor.is_none_or(|(maj, min)| sv.major == maj && sv.minor == min))
        .max()
}

/// One outdated Crossplane pin identified by `find_stale_pins`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StalePin {
    /// Go module path.
    pub module: String,
    /// Currently pinned version.
    pub pinned: String,
    /// Newest compatible version allowed by the minor-locked Upjet policy.
    pub newest_compatible: String,
    /// Whether this pin is minor-locked to Upjet's `go.mod`.
    pub minor_locked: bool,
}

/// Evaluates pinned module versions against available upstream releases and Upjet's own `go.mod`:
/// `MOVES_WITH_UPJET` modules (including `k8s.io/*`) advance **patch only** within Upjet's
/// required `(major, minor)`; all other modules advance to their newest stable release.
pub fn find_stale_pins(
    pinned_modules: &BTreeMap<String, String>,
    upjet_go_mod_requires: &BTreeMap<String, String>,
    available_versions: &BTreeMap<String, Vec<String>>,
) -> Vec<StalePin> {
    let mut stale = Vec::new();
    for (module, pinned_str) in pinned_modules {
        let Some(pinned_sv) = SemVer::parse_stable(pinned_str) else {
            continue;
        };
        let Some(avail) = available_versions.get(module) else {
            continue;
        };
        let is_locked =
            MOVES_WITH_UPJET.contains(&module.as_str()) || module.starts_with("k8s.io/");
        let lock_pair = if is_locked {
            upjet_go_mod_requires
                .get(module)
                .and_then(|v| SemVer::parse_stable(v))
                .map(|sv| (sv.major, sv.minor))
                .or(Some((pinned_sv.major, pinned_sv.minor)))
        } else {
            None
        };
        if let Some(newest) =
            newest_compatible(avail, lock_pair).filter(|newest| *newest > pinned_sv)
        {
            stale.push(StalePin {
                module: module.clone(),
                pinned: pinned_str.clone(),
                newest_compatible: newest.to_tag(),
                minor_locked: is_locked,
            });
        }
    }
    stale
}

/// Renders a Markdown summary table for stale Crossplane pins (zero timestamps for determinism).
pub fn render_stale_pins_markdown(stale: &[StalePin]) -> String {
    if stale.is_empty() {
        return "All Crossplane provider dependency pins are up to date.\n".to_string();
    }
    let mut md = String::from(
        "| Module | Pinned | Newest Compatible | Policy |\n| --- | --- | --- | --- |\n",
    );
    for item in stale {
        let policy = if item.minor_locked {
            "minor-locked to Upjet"
        } else {
            "latest stable"
        };
        md.push_str(&format!(
            "| `{}` | `{}` | `{}` | {} |\n",
            item.module, item.pinned, item.newest_compatible, policy
        ));
    }
    md
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openapi::{generate_openapi_spec, OpenApiBuildOptions};
    use tempfile::tempdir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn provider() -> GeneratedCrossplaneProvider {
        GeneratedCrossplaneProvider {
            files: BTreeMap::from([
                ("go.mod".to_string(), "module generated\n".to_string()),
                (
                    "config/zz_references.go".to_string(),
                    "package config\n".to_string(),
                ),
            ]),
            reference_resource_count: 0,
            server_owned_resource_count: 0,
        }
    }

    #[test]
    fn the_file_tree_lays_generated_files_over_the_static_ones() -> TestResult {
        let static_dir = tempfile::tempdir()?;
        std::fs::create_dir_all(static_dir.path().join("hack"))?;
        std::fs::write(
            static_dir.path().join("hack/boilerplate.go.txt"),
            "// boilerplate\n",
        )?;
        std::fs::write(static_dir.path().join("go.mod"), "module static\n")?;

        let tree = provider().file_tree(Some(static_dir.path()))?;
        assert_eq!(
            tree.files().keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "config/zz_references.go",
                "go.mod",
                "hack/boilerplate.go.txt"
            ]
        );
        assert_eq!(tree.get_text("go.mod"), Some("module generated\n"));

        // No static files (or none there): only the generated ones.
        assert_eq!(provider().file_tree(None)?.len(), 2);
        assert_eq!(
            provider()
                .file_tree(Some(&static_dir.path().join("missing")))?
                .len(),
            2
        );
        Ok(())
    }

    #[test]
    fn a_provider_that_cannot_be_written_reports_an_io_error() -> TestResult {
        let dir = tempfile::tempdir()?;
        let blocker = dir.path().join("provider");
        std::fs::write(&blocker, "a file, not a directory")?;
        let err = provider()
            .write_to_dir(&blocker, None)
            .err()
            .ok_or("expected an error")?;
        assert!(
            matches!(&err, CrossplaneCodegenError::Io(message) if message.contains("provider")),
            "{err}"
        );
        Ok(())
    }

    #[test]
    fn go_mod_requires_are_read_from_blocks_single_lines_and_comments() {
        let go_mod = "module example\n\
            \n\
            require github.com/single/line v1.0.0 // indirect\n\
            require (\n\
            \tgithub.com/in/block v2.3.4\n\
            \tgithub.com/no/version\n\
            \t// only a comment\n\
            )\n\
            replace github.com/in/block => ../block\n";
        assert_eq!(
            parse_go_mod_requires(go_mod),
            BTreeMap::from([
                ("github.com/in/block".to_string(), "v2.3.4".to_string()),
                ("github.com/single/line".to_string(), "v1.0.0".to_string()),
            ])
        );
        // `require` with a module but no version is no requirement.
        assert!(parse_go_mod_requires("require github.com/no/version\n").is_empty());
    }

    #[test]
    fn stable_versions_have_exactly_three_numeric_parts() {
        assert_eq!(
            SemVer::parse_stable(" v1.2.3 "),
            Some(SemVer {
                major: 1,
                minor: 2,
                patch: 3
            })
        );
        for unstable in ["v1.2.3.4", "v1.2", "1.2.3", "v1.2.x", "v1.2.3+incompatible"] {
            assert_eq!(SemVer::parse_stable(unstable), None, "{unstable}");
        }
    }

    #[test]
    fn pins_that_cannot_be_compared_or_are_newest_are_not_stale() {
        let pinned = BTreeMap::from([
            // Not a stable version: nothing to compare with.
            (
                "github.com/pseudo".to_string(),
                "v0.0.0-20260101-abc".to_string(),
            ),
            // No releases known.
            ("github.com/unknown".to_string(), "v1.0.0".to_string()),
            // Already the newest.
            ("github.com/current".to_string(), "v1.4.0".to_string()),
            // A k8s.io module Upjet does not require: locked to its own minor.
            ("k8s.io/kube-openapi".to_string(), "v0.35.1".to_string()),
        ]);
        let available = BTreeMap::from([
            ("github.com/pseudo".to_string(), vec!["v1.0.0".to_string()]),
            (
                "github.com/current".to_string(),
                vec!["v1.3.9".to_string(), "v1.4.0".to_string()],
            ),
            (
                "k8s.io/kube-openapi".to_string(),
                vec!["v0.35.2".to_string(), "v0.36.0".to_string()],
            ),
        ]);
        let stale = find_stale_pins(&pinned, &BTreeMap::new(), &available);
        assert_eq!(
            stale,
            vec![StalePin {
                module: "k8s.io/kube-openapi".to_string(),
                pinned: "v0.35.1".to_string(),
                newest_compatible: "v0.35.2".to_string(),
                minor_locked: true,
            }]
        );
    }

    #[test]
    fn crossplane_upjet_generation_determinism_and_minor_locked_pin_checker() -> TestResult {
        assert_eq!(UPJET_PIPELINE_STEPS.len(), 10);

        let spec = generate_openapi_spec(&OpenApiBuildOptions::default())?;
        let cp_opts = CrossplaneGenerateOptions::default();
        let cp_a = generate_crossplane_provider(&spec.document, &cp_opts)?;
        let cp_b = generate_crossplane_provider(&spec.document, &cp_opts)?;
        assert_eq!(cp_a.files, cp_b.files);
        assert!(cp_a.reference_resource_count > 10);
        assert!(cp_a.server_owned_resource_count > 10);

        let go_mod = cp_a.files.get("go.mod").ok_or("missing go.mod")?;
        assert!(go_mod.contains(UPJET_MODULE));
        assert!(go_mod.contains(UPJET_VERSION));
        assert!(go_mod.contains(K8S_PIN_VERSION));
        assert!(go_mod.contains("tool ("));
        assert!(go_mod.contains("replace ("));

        let zz_refs = cp_a
            .files
            .get("config/zz_references.go")
            .ok_or("missing zz_references.go")?;
        assert!(zz_refs.contains("var generatedReferences"));
        let zz_so = cp_a
            .files
            .get("config/zz_server_owned.go")
            .ok_or("missing zz_server_owned.go")?;
        assert!(zz_so.contains("var generatedServerOwned"));
        assert!(zz_so.contains("var generatedSharedUpdateOnly"));

        // Write to temp dir with static files copied in sorted order
        let static_src = tempdir()?;
        std::fs::create_dir_all(static_src.path().join("hack"))?;
        std::fs::write(
            static_src.path().join("hack/boilerplate.go.txt"),
            "// Apache 2.0\n",
        )?;
        let out_dir = tempdir()?;
        cp_a.write_to_dir(out_dir.path(), Some(static_src.path()))?;
        assert!(out_dir.path().join("hack/boilerplate.go.txt").is_file());
        assert!(out_dir.path().join("config/zz_references.go").is_file());

        // Pin checker: minor-locked policy for MOVES_WITH_UPJET & k8s.io/* vs unlocked latest stable!
        assert!(SemVer::parse_stable("v1.2.3").is_some());
        assert!(SemVer::parse_stable("v1.2.3-rc.1").is_none());
        assert_eq!(
            newest_compatible_release(
                &[
                    "v0.35.9".to_string(),
                    "v0.35.12".to_string(),
                    "v0.36.0".to_string(),
                    "v0.35.13-rc.1".to_string()
                ],
                Some((0, 35))
            )
            .as_deref(),
            Some("v0.35.12")
        );

        let parsed_mod = parse_go_mod_requires(go_mod);
        assert_eq!(
            parsed_mod.get(UPJET_MODULE).map(String::as_str),
            Some(UPJET_VERSION)
        );

        let upjet_requires = BTreeMap::from([
            ("k8s.io/api".to_string(), "v0.35.0".to_string()),
            (
                "github.com/crossplane/crossplane-runtime/v2".to_string(),
                "v2.0.0".to_string(),
            ),
        ]);
        let pinned = BTreeMap::from([
            ("k8s.io/api".to_string(), "v0.35.10".to_string()),
            (UPJET_MODULE.to_string(), "v2.5.1".to_string()),
        ]);
        let available = BTreeMap::from([
            (
                "k8s.io/api".to_string(),
                vec![
                    "v0.35.10".to_string(),
                    "v0.35.11".to_string(),
                    "v0.36.0".to_string(), // Must NOT jump to 0.36.0 because minor-locked to Upjet 0.35!
                ],
            ),
            (
                UPJET_MODULE.to_string(),
                vec!["v2.5.1".to_string(), "v2.6.0".to_string()],
            ),
        ]);
        let stale = find_stale_pins(&pinned, &upjet_requires, &available);
        assert_eq!(stale.len(), 2);
        let k8s_stale = stale
            .iter()
            .find(|s| s.module == "k8s.io/api")
            .ok_or("k8s stale")?;
        assert_eq!(k8s_stale.newest_compatible, "v0.35.11");
        assert!(k8s_stale.minor_locked);

        let upjet_stale = stale
            .iter()
            .find(|s| s.module == UPJET_MODULE)
            .ok_or("upjet stale")?;
        assert_eq!(upjet_stale.newest_compatible, "v2.6.0");
        assert!(!upjet_stale.minor_locked);

        let md = render_stale_pins_markdown(&stale);
        assert!(md.contains("minor-locked to Upjet"));
        assert!(md.contains("latest stable"));
        assert!(render_stale_pins_markdown(&[]).contains("up to date"));

        Ok(())
    }
}
