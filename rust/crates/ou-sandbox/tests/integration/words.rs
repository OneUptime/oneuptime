//! A syntax error names its place at the end: "Unexpected token '}' (line 2, column 5)".

/// What an error says, without the place of a syntax error.
pub(crate) fn without_place(error: Option<&str>) -> Option<&str> {
    let error = error?;
    Some(match error.rfind(" (line ") {
        Some(at) if error.ends_with(')') => &error[..at],
        _ => error,
    })
}
