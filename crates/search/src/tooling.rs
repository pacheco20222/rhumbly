//! Folders that hold instructions and notes of coding agents rather than the project's own code.

use rhumbly_store::FileRecord;

const FOLDERS: [&str; 5] = [".agents", ".claude", ".codex", ".cursor", ".gemini"];

/// The files outside agent tooling folders, then those inside, each in their original order.
pub(crate) fn last(files: Vec<FileRecord>) -> [Vec<FileRecord>; 2] {
    let (inside, outside): (Vec<_>, Vec<_>) = files.into_iter().partition(|file| {
        let mut folders = file.path.as_str().split('/');
        folders.next_back();
        folders.any(|folder| FOLDERS.contains(&folder))
    });
    [outside, inside]
}
