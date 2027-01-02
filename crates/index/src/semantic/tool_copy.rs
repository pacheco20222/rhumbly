//! What to tell a user whose indexer is refused for the permissions of its folders, as with a
//! Homebrew install below group-writable `/opt/homebrew`. The check itself is not relaxed.

use std::path::Path;

/// Indexers that are one native binary, so that a copy of the file works.
#[cfg(unix)]
const SINGLE_FILE: [&str; 2] = ["rust-analyzer", "scip-go"];
#[cfg(unix)]
const FOLDER: &str = "$HOME/.local/share/rhumbly/tools";

/// A command that copies `source` to a folder only the user can write, and the option that then
/// selects it. For a rustup proxy, which a copy cannot replace, the command that finds the real
/// toolchain binary. `None` when neither would help or be a safe shell command.
#[cfg(unix)]
pub(super) fn hint(key: &str, name: &str, source: &Path, home: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    if rhumbly_workspace::rustup::is_proxy(name, source) {
        return Some(format!(
            "this {name} is a rustup proxy; run `rustup which {name}` and pass the file it \
             prints: rhumbly index --semantic --trust-tool --semantic-tool {key}=<that path>"
        ));
    }
    if !SINGLE_FILE.contains(&name) || source.file_name()?.to_str()? != name {
        return None;
    }
    let writable = |path: &Path| {
        path.symlink_metadata()
            .is_ok_and(|metadata| metadata.mode() & 0o022 != 0)
    };
    // The source must be refused for its permissions, and the destination must not be.
    let destination = home.join(".local/share/rhumbly/tools");
    if !source.ancestors().any(writable) || destination.ancestors().any(writable) {
        return None;
    }
    let source = match source.strip_prefix(home) {
        Ok(relative) => format!("$HOME/{}", quotable(relative)?),
        Err(_) => quotable(source)?.to_owned(),
    };
    Some(format!(
        "copy it where only you can write and select the copy; run: \
         install -d -m 755 \"{FOLDER}\" && install -m 755 \"{source}\" \"{FOLDER}/{name}\", \
         then rhumbly index --semantic --trust-tool --semantic-tool {key}=\"{FOLDER}/{name}\""
    ))
}

#[cfg(not(unix))]
pub(super) fn hint(_: &str, _: &str, _: &Path, _: &Path) -> Option<String> {
    None
}

/// The path as text that means itself between double quotes.
#[cfg(unix)]
fn quotable(path: &Path) -> Option<&str> {
    path.to_str()
        .filter(|text| !text.contains(['"', '$', '`', '\\', '\n']))
}
