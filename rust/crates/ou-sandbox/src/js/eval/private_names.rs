//! The private names of classes (`#count`): only the code of their class reads and writes them.

use super::*;

/// Where the private names of a value are kept.
fn holder_of(object: &JsValue) -> Option<&SharedCell<JsObjectData>> {
    match object {
        JsValue::Object(cell) => Some(cell),
        JsValue::Class(class) => Some(&class.static_obj),
        _ => None,
    }
}

fn type_error(message: String) -> SandboxError {
    SandboxError::RuntimeError(format!("TypeError: {message}"))
}

/// Gives an object a field. A private one is not among its properties.
pub(super) fn define_field(cell: &SharedCell<JsObjectData>, key: String, value: JsValue) {
    if private_name(&key).is_some() {
        cell.insert_non_enumerable(key, value);
    } else {
        cell.insert(key, value);
    }
}

impl Evaluator {
    /// `object.#name`
    pub(super) async fn read_private(
        &self,
        object: &JsValue,
        key: &str,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let name = written_key(key);
        if let Some(cell) = holder_of(object) {
            if let Some(getter) = self.find_getter_for_object(cell, key) {
                return self
                    .call_user_fn(&getter, object.clone(), Vec::new(), depth + 1)
                    .await;
            }
            if self.find_setter_for_object(cell, key).is_some() {
                return Err(type_error(format!("'{name}' was defined without a getter")));
            }
            if has_property_in_chain(cell, key) {
                return Ok(read_object_property_sync(cell, key));
            }
        }
        Err(type_error(match object {
            JsValue::Null | JsValue::Undefined => format!(
                "Cannot read properties of {} (reading '{name}')",
                object.to_js_string()
            ),
            _ => format!(
                "Cannot read private member {name} from an object whose class did not declare it"
            ),
        }))
    }

    /// `object.#name = value`. A frozen object keeps its private fields open.
    pub(super) async fn write_private(
        &self,
        object: &JsValue,
        key: &str,
        value: JsValue,
        nest_depth: usize,
        depth: usize,
    ) -> Result<(), SandboxError> {
        let name = written_key(key);
        if let Some(cell) = holder_of(object) {
            if cell.get(key).is_some() {
                check_nesting_at(&value, nest_depth)?;
                cell.insert_non_enumerable(key.to_string(), value);
                return self.host.memory.check();
            }
            if let Some(setter) = self.find_setter_for_object(cell, key) {
                self.call_user_fn(&setter, object.clone(), vec![value], depth + 1)
                    .await?;
                return Ok(());
            }
            if self.find_getter_for_object(cell, key).is_some() {
                return Err(type_error(format!("'{name}' was defined without a setter")));
            }
            if has_property_in_chain(cell, key) {
                return Err(type_error(format!(
                    "Private method '{name}' is not writable"
                )));
            }
        }
        Err(match object {
            JsValue::Null | JsValue::Undefined => cannot_set(object, &JsValue::string(name)),
            _ => type_error(format!(
                "Cannot write private member {name} to an object whose class did not declare it"
            )),
        })
    }
}
