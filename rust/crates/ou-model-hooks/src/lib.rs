//! The hooks of the models no domain crate owns (`ou-model-hooks`): what Node's
//! `DatabaseService` subclasses for them override, run by `PgService` where Node runs it.
//!
//! [`register_model_hooks`] registers every one of them; the server calls it, as it calls
//! each crate's, into the one `PgHookRegistry` it hands every `PgService`.

use ou_db_pg::{HookRegistryError, PgHookRegistry};

/// What these hooks need beside the service each write runs through.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ModelHookDeps {}

/// Registers the hooks of every model this crate owns into `registry`.
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    let _ = (registry, deps);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_hook_registers_once() -> Result<(), HookRegistryError> {
        let mut registry = PgHookRegistry::new();
        register_model_hooks(&mut registry, &ModelHookDeps::default())?;
        assert!(registry.is_empty());
        Ok(())
    }
}
