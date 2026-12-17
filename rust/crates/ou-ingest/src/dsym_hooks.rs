//! What is checked of a build's symbols written through the API (`TelemetryDsymService`): the
//! binary's UUID, kept one way, its symbols in the form crashes are read with, and its name and
//! architecture. Their size and count are worked out here, never sent.

use crate::dsym::{
    count_stored_apple_symbols, is_stored_apple_symbols, js_slice, normalize_apple_debug_id,
};
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate};
use serde_json::{json, Value};

/// The most a build's symbols may weigh (`MAX_DSYM_SYMBOLS_SIZE_IN_BYTES`).
const MAX_SYMBOLS_BYTES: usize = 64 * 1024 * 1024;

/// The longest name kept (`ColumnLength.ShortText`).
const SHORT_TEXT: usize = 100;

/// The hooks of `TelemetryDsym`.
#[derive(Debug, Clone, Copy, Default)]
pub struct TelemetryDsymHooks;

fn bad<T>(message: impl Into<String>) -> Result<T, DbError> {
    Err(DbError::BadData(message.into()))
}

#[async_trait]
impl ModelHooks for TelemetryDsymHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let text = |column: &str| data.get(column).and_then(Value::as_str);
        let Some(debug_id) = text("debugId").and_then(normalize_apple_debug_id) else {
            return bad(
                "The binary's UUID is required: 32 hexadecimal digits, with or without dashes.",
            );
        };
        let Some(symbols) = text("symbols").filter(|symbols| !symbols.is_empty()) else {
            return bad("The dSYM's symbols are required.");
        };
        if symbols.len() > MAX_SYMBOLS_BYTES {
            return bad(
                "The dSYM's symbols are too large: at most 64\u{a0}MB are kept per binary.",
            );
        }
        if !is_stored_apple_symbols(symbols) {
            return bad("The dSYM's symbols are not in the form OneUptime keeps them. Upload the dSYM itself, or what the OneUptime CLI reads from it.");
        }
        let short = |column: &str| {
            text(column)
                .map(|value| js_slice(value.trim(), SHORT_TEXT))
                .filter(|value| !value.is_empty())
        };
        let Some(binary_name) = short("binaryName") else {
            return bad("The binary's name is required.");
        };
        let Some(architecture) = short("architecture") else {
            return bad("The binary's architecture is required.");
        };
        let app_name = short("appName");
        data.insert("debugId".to_string(), json!(debug_id));
        data.insert("binaryName".to_string(), json!(binary_name));
        data.insert("architecture".to_string(), json!(architecture));
        if let Some(app_name) = app_name {
            data.insert("appName".to_string(), json!(app_name));
        }
        Ok(OnCreate::new(create_by))
    }

    /// The symbols' size and count, OneUptime's own to write.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &mut on_create.create_by.data;
        let symbols = data
            .get("symbols")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let (size, count) = (symbols.len(), count_stored_apple_symbols(symbols));
        data.insert("sizeInBytes".to_string(), json!(size));
        data.insert("symbolCount".to_string(), json!(count));
        Ok(())
    }
}
