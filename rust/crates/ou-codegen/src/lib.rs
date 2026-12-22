//! Native deterministic Rust code generation for OpenAPI 3.1/3.0,
//! 32-shard Terraform Provider (Protocol 6.0), Crossplane Upjet v2 provider,
//! the MCP server's tool schemas and the `@oneuptime/sdk` TypeScript models,
//! driven directly from `ou-schema-ir` (`#13757`), and the
//! `oneuptime generate` command that writes or checks them (`generate`).

pub mod crossplane;
pub mod files;
pub mod generate;
pub mod mcp;
pub mod openapi;
pub mod terraform;
pub mod ts_sdk;
pub mod ui_models;

pub use crossplane::{
    find_stale_pins, generate_crossplane_provider, newest_compatible_release,
    parse_go_mod_requires, render_stale_pins_markdown, CrossplaneCodegenError,
    CrossplaneGenerateOptions, GeneratedCrossplaneProvider, SemVer, StalePin, CROSSPLANE_GO_MODULE,
    CROSSPLANE_GO_VERSION, K8S_PIN_VERSION, MOVES_WITH_UPJET, UPJET_MODULE, UPJET_PIPELINE_STEPS,
    UPJET_VERSION,
};
pub use files::{read_directory, FilesError, GeneratedFiles, Staleness, WriteSummary};
pub use generate::{
    find_repo_root, generate_into, generate_target, run_generate, run_generate_in, GenerateArgs,
    GenerateContext, GenerateError, GenerateTarget,
};
pub use mcp::{generate_mcp_tool_schemas, mcp_tools_document, MCP_TOOLS_FILE};
pub use openapi::{
    category_for_table, ch_column_openapi_type, deterministic_gzip, generate_openapi_spec,
    pg_column_openapi_type, sha256_hex, should_exclude_api_for_permissions, ColumnOpenApiType,
    GeneratedOpenApiSpec, OpenApiBuildOptions, OpenApiError, OpenApiHttpState, OpenApiVersion,
    QueryOperatorFamily, API_RESOURCE_CATEGORIES, OPENAPI_MAX_GZIP_BYTES, OPENAPI_MAX_JSON_BYTES,
    SERVER_URL_PLACEHOLDER,
};
pub use terraform::{
    check_shard_sizes, discover_terraform_models, extract_pure_apache2_license, fnv1a32,
    generate_terraform_provider, generated_file_path, shard_name, shard_names, shard_of,
    to_go_pascal, to_snake_case, GeneratedTerraformProvider, TerraformAttribute,
    TerraformCodegenError, TerraformGenerateOptions, TerraformModelSpec, MAX_SHARD_BYTES,
    PROVIDER_PACKAGE_DIR, SHARD_COUNT, TERRAFORM_GO_MODULE,
};
pub use ts_sdk::{
    ch_ts_type, generate_ts_sdk, generate_ts_sdk_from_schema_ir, generate_ts_sdk_with_internal,
    pg_ts_type, schema_ir_models, AnalyticsModelSpec, DatabaseModelSpec, TsSdkError, TsType,
    INTERNAL_MODELS_DIRECTORY, UI_INTERNAL_DATABASE_MODELS,
};
pub use ui_models::{
    generate_ui_models, generate_ui_models_from_schema_ir, ui_schema_ir_models,
    UiAnalyticsModelSpec, UiDatabaseModelSpec, UI_MODELS_HEADER,
};
