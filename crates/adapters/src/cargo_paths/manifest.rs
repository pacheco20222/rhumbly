//! The parts of `Cargo.toml` that say what a crate is called in code.

use toml_edit::{Document, Item, TableLike};

const DEPENDENCY_CAP: usize = 1024;

#[derive(Default)]
pub struct CargoManifest {
    pub(super) package: Option<String>,
    lib_name: Option<String>,
    pub(super) dependencies: Vec<Dependency>,
    pub(super) workspace_dependencies: Vec<Dependency>,
}

#[derive(Clone)]
pub(super) struct Dependency {
    pub(super) key: String,
    /// The package name, when the key renames it.
    pub(super) package: Option<String>,
    pub(super) path: Option<String>,
    /// Declared by `[workspace.dependencies]`.
    pub(super) inherited: bool,
}

impl CargoManifest {
    /// None for text that is not a TOML document.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let document = Document::parse(std::str::from_utf8(bytes).ok()?).ok()?;
        let root = document.as_table();
        let mut manifest = Self {
            package: name(root.get("package")),
            lib_name: name(root.get("lib")),
            ..Self::default()
        };
        for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
            read(root.get(key), &mut manifest.dependencies);
            let targets = root.get("target").and_then(Item::as_table_like);
            for (_, target) in targets.into_iter().flat_map(|table| table.iter()) {
                let table = target.as_table_like().and_then(|table| table.get(key));
                read(table, &mut manifest.dependencies);
            }
        }
        let workspace = root.get("workspace").and_then(Item::as_table_like);
        let inherited = workspace.and_then(|table| table.get("dependencies"));
        read(inherited, &mut manifest.workspace_dependencies);
        Some(manifest)
    }

    /// The name that a path in code uses for this crate's library.
    pub(super) fn code_name(&self) -> Option<String> {
        self.lib_name
            .as_deref()
            .or(self.package.as_deref())
            .map(identifier)
    }
}

pub(super) fn identifier(name: &str) -> String {
    name.replace('-', "_")
}

fn name(table: Option<&Item>) -> Option<String> {
    string(table?.as_table_like()?, "name")
}

fn string(table: &dyn TableLike, key: &str) -> Option<String> {
    table.get(key)?.as_str().map(str::to_owned)
}

fn read(table: Option<&Item>, found: &mut Vec<Dependency>) {
    let Some(table) = table.and_then(Item::as_table_like) else {
        return;
    };
    for (key, value) in table.iter() {
        if found.len() == DEPENDENCY_CAP {
            return;
        }
        let fields = value.as_table_like();
        found.push(Dependency {
            key: key.to_owned(),
            package: fields.and_then(|fields| string(fields, "package")),
            path: fields.and_then(|fields| string(fields, "path")),
            inherited: fields
                .and_then(|fields| fields.get("workspace"))
                .and_then(Item::as_bool)
                == Some(true),
        });
    }
}
