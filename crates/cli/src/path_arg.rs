//! Repository paths as typed in a shell.

use rhumbly_core::{CoreError, RelativePath};
use std::convert::Infallible;

/// Windows shells complete paths with `\`, which is never part of a Windows file name.
/// Elsewhere it is a valid name character, so the text is kept as typed.
pub(crate) fn portable_path(text: &str) -> Result<String, Infallible> {
    Ok(if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.to_owned()
    })
}

/// [`portable_path`] for arguments that are validated while parsing.
pub(crate) fn relative_path(text: &str) -> Result<RelativePath, CoreError> {
    let Ok(text) = portable_path(text);
    RelativePath::new(text)
}
