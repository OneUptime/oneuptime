//! Native deterministic Rust code generation for OpenAPI 3.1/3.0,
//! 32-shard Terraform Provider (Protocol 6.0), and Crossplane Upjet v2 provider
//! driven directly from `ou-schema-ir` (`#13757`).

pub mod crossplane;
pub mod openapi;
pub mod terraform;

pub use crossplane::{
    find_stale_pins, generate_crossplane_provider, newest_compatible_release,
    parse_go_mod_requires, render_stale_pins_markdown, CrossplaneCodegenError,
    CrossplaneGenerateOptions, GeneratedCrossplaneProvider, SemVer, StalePin, CROSSPLANE_GO_MODULE,
    CROSSPLANE_GO_VERSION, K8S_PIN_VERSION, MOVES_WITH_UPJET, UPJET_MODULE, UPJET_PIPELINE_STEPS,
    UPJET_VERSION,
};
pub use openapi::{
    category_for_table, deterministic_gzip, generate_openapi_spec, sha256_hex,
    should_exclude_api_for_permissions, GeneratedOpenApiSpec, OpenApiBuildOptions, OpenApiError,
    OpenApiHttpState, OpenApiVersion, QueryOperatorFamily, API_RESOURCE_CATEGORIES,
    OPENAPI_MAX_GZIP_BYTES, OPENAPI_MAX_JSON_BYTES, SERVER_URL_PLACEHOLDER,
};
pub use terraform::{
    check_shard_sizes, discover_terraform_models, extract_pure_apache2_license, fnv1a32,
    generate_terraform_provider, generated_file_path, shard_name, shard_names, shard_of,
    to_go_pascal, to_snake_case, GeneratedTerraformProvider, TerraformAttribute,
    TerraformCodegenError, TerraformGenerateOptions, TerraformModelSpec, MAX_SHARD_BYTES,
    PROVIDER_PACKAGE_DIR, SHARD_COUNT, TERRAFORM_GO_MODULE,
};
