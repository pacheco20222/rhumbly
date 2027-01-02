//! What the module path written before a Rust call, as in `names::source_text()`, says about a
//! definition. The resolution itself is shared with the graph.

use super::{Owners, imported::LookupError, policy::Targets};
use crate::calls::state::State;
use rhumbly_adapters::rust_modules::{
    FileFacts, Place, Reach, Resolver, Sources, UseRow, is_free, is_type_path,
};
use rhumbly_core::{Language, RelativePath};
use rhumbly_store::{CallDefinition, StoreError};
use std::rc::Rc;

/// Most definitions of one file that resolution reads.
const FILE_DEFINITION_CAP: usize = 4096;

/// Whether the dot-separated `qualifier` can be a module path to a free definition at all.
pub(in crate::calls) fn admissible(qualifier: &str, definition: &CallDefinition) -> bool {
    let symbol = &definition.symbol;
    symbol.language == "rust" && is_free(symbol.kind) && !is_type_path(qualifier)
}

/// The published files, read through the query's limits.
struct Published<'a, 'b, 'db> {
    state: &'a mut State<'b, 'db>,
    owners: &'a mut Owners,
    /// The first lookup that failed, which leaves the resolution unproven.
    failed: Option<LookupError>,
}

impl Published<'_, '_, '_> {
    fn load(&mut self, path: &str) -> Result<Rc<FileFacts>, LookupError> {
        if let Some(facts) = self.owners.imports.rust_files.get(path) {
            return Ok(Rc::clone(facts));
        }
        let Ok(relative) = RelativePath::new(path) else {
            return Ok(Rc::default());
        };
        let found =
            self.state
                .snapshot
                .file_definitions(&relative, Language::Rust, FILE_DEFINITION_CAP);
        let scan = self
            .state
            .guard(found)
            .map_err(LookupError::Store)?
            .ok_or(LookupError::Aborted)?;
        let imports = self.owners.imports.import_names(self.state, &relative)?;
        let uses = imports.iter().flat_map(|imports| &imports.rows);
        let uses = uses.filter_map(|row| {
            Some(UseRow {
                local: row.local.clone(),
                imported: row.imported.clone(),
                module: row.module.clone()?,
                start: row.range.start(),
            })
        });
        let definitions = scan.definitions.iter().filter_map(|definition| {
            let symbol = &definition.symbol;
            let range = symbol.range?;
            Some((
                symbol.kind,
                symbol.name.as_str(),
                symbol.container.as_deref(),
                range.start(),
                range.end(),
            ))
        });
        let facts = Rc::new(FileFacts::new(definitions, uses.collect()));
        let bytes = facts.free.len() + facts.modules.len() + facts.uses.len();
        if !self.state.charge_lookup(path.len() + bytes * 64) {
            return Err(LookupError::Aborted);
        }
        let files = &mut self.owners.imports.rust_files;
        files.insert(path.to_owned(), Rc::clone(&facts));
        Ok(facts)
    }
}

impl Sources for Published<'_, '_, '_> {
    fn exists(&mut self, path: &str) -> bool {
        let found = self.owners.imports.file_exists(self.state, path);
        found.unwrap_or_else(|error| {
            self.failed.get_or_insert(error);
            false
        })
    }

    fn facts(&mut self, path: &str) -> Rc<FileFacts> {
        self.load(path).unwrap_or_else(|error| {
            self.failed.get_or_insert(error);
            Rc::default()
        })
    }
}

/// What a path written at `offset` of `caller` reaches for `name`. A lookup that was cut proves
/// nothing.
pub(super) fn targets(
    state: &mut State<'_, '_>,
    owners: &mut Owners,
    (caller, offset): (&RelativePath, u64),
    qualifier: &str,
    name: &str,
) -> Result<Option<Targets<'static>>, StoreError> {
    let crates = match owners.imports.crate_map(state) {
        Ok(crates) => crates,
        Err(LookupError::Aborted) => return Ok(None),
        Err(LookupError::Store(error)) => return Err(error),
    };
    let mut sources = Published {
        state,
        owners,
        failed: None,
    };
    let place = Place {
        file: caller.as_str(),
        offset,
    };
    let reach = Resolver::new(&crates, &mut sources).reach(&place, qualifier, name);
    let found = match reach {
        Reach::Nothing => Some(Targets::Empty),
        Reach::ByName => None,
        Reach::Defined { module, imported } => {
            let starts = sources.facts(&module.file).starts(&module.inline, name);
            Some(Targets::RustDefined {
                certain: starts.len() == 1,
                starts,
                file: module.file,
                imported,
            })
        }
    };
    match sources.failed {
        None => Ok(found),
        Some(LookupError::Aborted) => Ok(None),
        Some(LookupError::Store(error)) => Err(error),
    }
}

/// The targets of a call with a module path. A path that proves no module leaves the name
/// matches, except that a type path never reaches a free function.
pub(super) fn policy(
    state: &mut State<'_, '_>,
    owners: &mut Owners,
    place: (&RelativePath, u64),
    qualifier: &str,
    name: &str,
) -> Result<Targets<'static>, StoreError> {
    let found = targets(state, owners, place, qualifier, name)?;
    Ok(found.unwrap_or_else(|| {
        if is_type_path(qualifier) {
            Targets::RustTypePath
        } else {
            Targets::Name
        }
    }))
}
