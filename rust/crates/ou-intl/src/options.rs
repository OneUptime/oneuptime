//! Reading a script's options, with the errors V8 throws for those that are wrong.

use crate::shared::shared;
use crate::value::{Error, Value};

/// The options given to `Intl.<service>`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Options<'a> {
    service: &'static str,
    given: &'a Value,
}

impl<'a> Options<'a> {
    /// The options of a service that takes anything but `null` for them.
    pub(crate) fn required(service: &'static str, given: &'a Value) -> Result<Options<'a>, Error> {
        if *given == Value::Null {
            return Err(Error::type_error(format!(
                "{service} called on null or undefined"
            )));
        }
        Ok(Options { service, given })
    }

    /// The options of a service that takes nothing but objects for them.
    pub(crate) fn object(service: &'static str, given: &'a Value) -> Result<Options<'a>, Error> {
        if *given != Value::Undefined && !given.is_object() {
            return Err(Error::type_error("invalid_argument"));
        }
        Ok(Options { service, given })
    }

    /// Whether the option was given.
    pub(crate) fn has(&self, name: &str) -> bool {
        *self.given.get(name) != Value::Undefined
    }

    /// The option as a text.
    pub(crate) fn text(&self, name: &str) -> Option<String> {
        match self.given.get(name) {
            Value::Undefined => None,
            value => Some(value.to_text()),
        }
    }

    pub(crate) fn bool(&self, name: &str) -> Option<bool> {
        match self.given.get(name) {
            Value::Undefined => None,
            value => Some(value.to_bool()),
        }
    }

    /// The option as one of the texts it may be.
    pub(crate) fn one_of(
        &self,
        name: &str,
        allowed: &[&'static str],
    ) -> Result<Option<&'static str>, Error> {
        let Some(text) = self.text(name) else {
            return Ok(None);
        };
        allowed
            .iter()
            .find(|value| **value == text)
            .map(|value| Some(*value))
            .ok_or_else(|| {
                Error::range(format!(
                    "Value {text} out of range for {} options property {name}",
                    self.service
                ))
            })
    }

    /// The option as a whole number from `least` to `most`.
    pub(crate) fn number(
        &self,
        name: &str,
        least: usize,
        most: usize,
    ) -> Result<Option<usize>, Error> {
        match self.given.get(name) {
            Value::Undefined => Ok(None),
            value => {
                let number = value.to_number();
                if number.is_nan() || number < least as f64 || number > most as f64 {
                    return Err(Error::range(format!("{name} value is out of range.")));
                }
                Ok(Some(number.floor() as usize))
            }
        }
    }

    /// Whether the option is `true` itself.
    pub(crate) fn is_true(&self, name: &str) -> bool {
        *self.given.get(name) == Value::Bool(true)
    }

    /// An option such as `calendar`, whose value has the form of a tag's part.
    pub(crate) fn key_type(&self, name: &str) -> Result<Option<String>, Error> {
        let Some(text) = self.text(name) else {
            return Ok(None);
        };
        let is_valid = text.split('-').all(|part| {
            (3..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
        });
        if !is_valid {
            return Err(Error::range(format!("Invalid {name} : {text}")));
        }
        let value = text.to_lowercase();
        let renamed = match name {
            "calendar" => shared().canonical.types.get("ca"),
            _ => None,
        };
        Ok(Some(
            renamed
                .and_then(|names| names.get(&value))
                .cloned()
                .unwrap_or(value),
        ))
    }

    /// `localeMatcher` is read for its errors only: both ways find the same language.
    pub(crate) fn check_matcher(&self) -> Result<(), Error> {
        self.one_of("localeMatcher", &["lookup", "best fit"])?;
        Ok(())
    }
}
