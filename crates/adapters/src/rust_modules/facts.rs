//! What path resolution reads from one file.

use rhumbly_core::SymbolKind;

/// One name that a `use` declaration binds; a glob has no local name.
pub struct UseRow {
    pub local: Option<String>,
    pub imported: String,
    /// The path before the imported name, as `a::b`.
    pub module: String,
    pub start: u64,
}

/// What path resolution needs to know about one file.
#[derive(Default)]
pub struct FileFacts {
    /// Modules by name and byte range, both declarations and inline bodies.
    pub modules: Vec<(String, u64, u64)>,
    /// Definitions that a module path can name, by name and start byte.
    pub free: Vec<(String, u64)>,
    pub uses: Vec<UseRow>,
    /// Byte ranges of functions, which limit the `use` declarations inside them.
    functions: Vec<(u64, u64)>,
}

/// A definition as resolution reads it: kind, name, container and byte range.
pub type Definition<'a> = (SymbolKind, &'a str, Option<&'a str>, u64, u64);

/// Whether a module path can name a definition of this kind.
pub fn is_free(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Function | SymbolKind::Struct | SymbolKind::Macro
    )
}

impl FileFacts {
    pub fn new<'a>(
        definitions: impl Iterator<Item = Definition<'a>> + Clone,
        uses: Vec<UseRow>,
    ) -> Self {
        let mut facts = Self {
            uses,
            ..Self::default()
        };
        facts.modules = definitions
            .clone()
            .filter(|definition| definition.0 == SymbolKind::Module)
            .map(|(_, name, _, start, end)| (name.to_owned(), start, end))
            .collect();
        facts.functions = definitions
            .clone()
            .filter(|definition| is_function(definition.0))
            .map(|(_, _, _, start, end)| (start, end))
            .collect();
        // A definition inside a function has no path, so its container is more than modules.
        facts.free = definitions
            .filter(|(kind, _, container, start, _)| {
                is_free(*kind) && container.unwrap_or("") == facts.inline_at(*start).join(".")
            })
            .map(|(_, name, _, start, _)| (name.to_owned(), start))
            .collect();
        facts
    }

    /// Whether this file writes anything inside the module.
    pub(super) fn has_body(&self, inline: &[String]) -> bool {
        let inside = |start: u64| self.inline_at(start).starts_with(inline);
        self.modules.iter().any(|(_, start, _)| inside(*start))
            || self.free.iter().any(|(_, start)| inside(*start))
            || self.uses.iter().any(|row| inside(row.start))
    }

    /// The start bytes of the definitions of `name` in one inline module.
    pub fn starts(&self, inline: &[String], name: &str) -> Vec<u64> {
        self.free
            .iter()
            .filter(|(found, start)| found == name && self.inline_at(*start) == inline)
            .map(|(_, start)| *start)
            .collect()
    }

    /// The inline modules around a byte of the file, outermost first.
    pub fn inline_at(&self, offset: u64) -> Vec<String> {
        let mut around: Vec<_> = self
            .modules
            .iter()
            .filter(|(_, start, end)| *start < offset && offset < *end)
            .collect();
        around.sort_by_key(|(_, start, _)| *start);
        around.iter().map(|(name, _, _)| name.clone()).collect()
    }

    /// Whether a `use` applies at byte `at` of this file, or to the whole module without `at`.
    /// A `use` never applies to its own path.
    pub(super) fn applies(&self, row: &UseRow, at: Option<u64>) -> bool {
        at != Some(row.start)
            && self
                .functions_around(row.start)
                .all(|(start, end)| at.is_some_and(|at| *start < at && at < *end))
    }

    /// Whether a `use` is written inside a function, where it can hide a module-level name.
    pub(super) fn in_function(&self, row: &UseRow) -> bool {
        self.functions_around(row.start).next().is_some()
    }

    fn functions_around(&self, offset: u64) -> impl Iterator<Item = &(u64, u64)> {
        self.functions
            .iter()
            .filter(move |(start, end)| *start < offset && offset < *end)
    }

    /// Whether one inline module declares the module `name`, with a body or as a file.
    pub(super) fn declarations(&self, inline: &[String], name: &str) -> usize {
        self.modules
            .iter()
            .filter(|(found, start, _)| found == name && self.inline_at(*start) == inline)
            .count()
    }
}

fn is_function(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor
    )
}
