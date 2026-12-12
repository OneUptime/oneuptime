//! Bounded zero-unsafe ECMAScript interpreter module.

pub mod ast;
pub mod eval;
pub mod lexer;
pub mod parser;
pub mod value;

use crate::error::SandboxError;
use crate::host::HostRuntime;
use crate::js::eval::Evaluator;
use crate::js::parser::parse_program;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// Parses and executes `code` asynchronously inside `host`, enforcing wall-clock timeout,
/// instruction fuel, memory budget, and timer cancellation.
pub async fn execute_js(
    code: &str,
    args: &Value,
    host: Arc<HostRuntime>,
) -> Result<Value, SandboxError> {
    let stmts = parse_program(code)?;
    let evaluator = Evaluator::new(Arc::clone(&host));
    let root_env = evaluator.create_root_env(args)?;
    let timeout = Duration::from_millis(host.timeout_ms.max(1));

    let res = tokio::time::timeout(timeout, evaluator.run_program(&stmts, root_env)).await;
    evaluator.cancel_all_timers();

    match res {
        Ok(Ok(js_val)) => Ok(js_val.to_json().unwrap_or(Value::Null)),
        Ok(Err(err)) => Err(err),
        Err(_) => Err(SandboxError::Timeout {
            timeout_ms: host.timeout_ms,
        }),
    }
}
