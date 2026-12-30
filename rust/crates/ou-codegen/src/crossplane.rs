//! Deterministic Crossplane Upjet v2 provider code generator (`Crossplane/provider-oneuptime`),
//! `config/zz_references.go`, `config/zz_server_owned.go` and pinned `go.mod` (`#13757`).

use crate::files::{read_directory, FilesError, GeneratedFiles};
use crate::terraform::{discover_terraform_models, TerraformCodegenError, TERRAFORM_GO_MODULE};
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

/// Errors arising during Crossplane provider codegen.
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
    /// Release version string (e.g. `"19.0.0"`).
    pub version: String,
    /// Relative path from Crossplane output dir to generated Terraform provider (`replace` directive).
    pub terraform_provider_rel_path: String,
    /// Optional explicit Terraform name overrides.
    pub name_overrides: BTreeMap<String, String>,
}

impl Default for CrossplaneGenerateOptions {
    fn default() -> Self {
        Self {
            version: "19.0.0".to_string(),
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
    #[cfg(test)]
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
    fn a_crossplane_provider_is_generated_the_same_each_time() -> TestResult {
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

        Ok(())
    }
}
