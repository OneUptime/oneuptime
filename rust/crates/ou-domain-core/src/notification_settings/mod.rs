//! Validation, secret-merging, and default-settlement hooks for project SMS/call providers,
//! SMTP/Amazon SES email settings, and OpenStack project notices.

pub(super) use crate::cloud_connections::{
    extract_uuid_value, merge_flat_provider_secrets, parse_json_object, random_hex_secret_32,
    row_str, row_to_json_string, validate_outbound_http_url, PROJECT_CALL_SMS_SENDING_COLUMNS,
    PROJECT_SMTP_SENDING_COLUMNS,
};
pub(super) use crate::openstack_notices::NoticeAddress;
pub(super) use async_trait::async_trait;
pub(super) use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
pub(super) use ou_model_hooks::WebhookAddresses;
pub(super) use ou_notifications::model_hooks::release_twilio_numbers_for_call_sms_config;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::PgPool;
pub(super) use std::sync::Arc;
pub(super) use url::Url;
pub(super) use uuid::Uuid;

mod call_sms_providers;
mod notification_hooks;

pub use notification_hooks::{
    register_notification_setting_hooks, register_notification_setting_hooks_with_webhooks,
    settle_project_call_sms_defaults,
};
