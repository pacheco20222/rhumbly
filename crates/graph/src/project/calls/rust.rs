//! Calls bound by a Rust path or `use` declaration, and calls through an import rename, linked by
//! the same resolution that search applies.

use super::super::nodes::{LookupIndex, SymbolEntry};
use super::imported::ImportResolver;
use rhumbly_adapters::rust_modules::{
    FileFacts, Place, Reach, Resolver, Sources, is_free, is_type_path,
};
use rhumbly_core::{Certainty, Language, ReceiverKind, ReferenceKind, RelativePath};
use rhumbly_store::{StoreError, StoredReference};
use std::rc::Rc;

pub(super) type Linked<'a> = (Vec<&'a SymbolEntry>, Certainty);

/// The targets that imports and paths show for a call. None leaves the call to the name rules.
pub(super) fn linked<'a>(
    resolver: &mut ImportResolver<'_, '_>,
    language: Language,
    reference: &StoredReference,
    caller: &RelativePath,
    symbols: &'a [SymbolEntry],
    lookup: &LookupIndex,
) -> Result<Option<Linked<'a>>, StoreError> {
    if reference.kind != ReferenceKind::Call {
        return Ok(None);
    }
    if let Some(qualifier) = reference
        .qualifier
        .as_deref()
        .filter(|_| language == Language::Rust && reference.receiver == ReceiverKind::Path)
    {
        let place = (caller, reference.range.start());
        let name = &reference.name;
        let found = defined(resolver, place, qualifier, name, symbols, lookup)?;
        return Ok(found
            .map(proven)
            .or_else(|| by_name(qualifier, name, symbols, lookup)));
    }
    let imports = resolver.names(caller)?;
    let row = reference.import_ordinal.and_then(|ordinal| {
        imports
            .as_deref()?
            .rows
            .iter()
            .find(|row| row.ordinal == ordinal)
    });
    let Some(row) = row else {
        return Ok(None);
    };
    let renamed = row.local.as_deref() == Some(reference.name.as_str())
        && row.imported != reference.name
        && row.imported != "*";
    if language == Language::Rust {
        let Some(module) = row.module.as_deref() else {
            return Ok(None);
        };
        let qualifier = module.replace("::", ".");
        let place = (caller, row.range.start());
        let name = &row.imported;
        let found = defined(resolver, place, &qualifier, name, symbols, lookup)?;
        // A renamed call that proves no module keeps the imported name's definitions.
        return Ok(found.map(proven).or_else(|| {
            renamed
                .then(|| by_name(&qualifier, name, symbols, lookup))
                .flatten()
        }));
    }
    if !renamed {
        return Ok(None);
    }
    let mut original = reference.clone();
    original.name = row.imported.clone();
    let candidates = lookup
        .invocable_by_name
        .get(&(language, original.name.clone()));
    let Some(candidates) = candidates else {
        return Ok(None);
    };
    let found = resolver.targets(language, &original, caller, candidates, symbols, lookup)?;
    Ok(found.map(|targets| (targets, Certainty::Inferred)))
}

/// The definitions that a Rust path names: none for a path out of the repository or to a module
/// without the name. None when no module is proven.
fn defined<'a>(
    resolver: &mut ImportResolver<'_, '_>,
    (caller, offset): (&RelativePath, u64),
    qualifier: &str,
    name: &str,
    symbols: &'a [SymbolEntry],
    lookup: &LookupIndex,
) -> Result<Option<Vec<&'a SymbolEntry>>, StoreError> {
    let crates = resolver.crate_map();
    let mut sources = Published {
        resolver,
        symbols,
        failed: None,
    };
    let place = Place {
        file: caller.as_str(),
        offset,
    };
    let reach = Resolver::new(&crates, &mut sources).reach(&place, qualifier, name);
    let found = match reach {
        Reach::Nothing => Some(Vec::new()),
        Reach::ByName => None,
        Reach::Defined { module, .. } => {
            let starts = sources.facts(&module.file).starts(&module.inline, name);
            Some(
                named(Language::Rust, name, symbols, lookup)
                    .filter(|symbol| {
                        symbol.path.as_str() == module.file
                            && symbol
                                .range
                                .is_some_and(|range| starts.contains(&range.start()))
                    })
                    .collect(),
            )
        }
    };
    sources.failed.map_or(Ok(found), Err)
}

/// Every free definition of the name, which a path that proves no module may reach.
fn by_name<'a>(
    qualifier: &str,
    name: &str,
    symbols: &'a [SymbolEntry],
    lookup: &LookupIndex,
) -> Option<Linked<'a>> {
    let free: Vec<_> = named(Language::Rust, name, symbols, lookup)
        .filter(|symbol| is_free(symbol.kind) && !is_type_path(qualifier))
        .collect();
    (!free.is_empty()).then_some((free, Certainty::Candidate))
}

fn proven(targets: Vec<&SymbolEntry>) -> Linked<'_> {
    let certainty = match targets.len() {
        0 => Certainty::Unresolved,
        1 => Certainty::Inferred,
        _ => Certainty::Candidate,
    };
    (targets, certainty)
}

struct Published<'r, 'a, 'db> {
    resolver: &'r mut ImportResolver<'a, 'db>,
    symbols: &'r [SymbolEntry],
    failed: Option<StoreError>,
}

impl Sources for Published<'_, '_, '_> {
    fn exists(&mut self, path: &str) -> bool {
        self.resolver.has_file(path).unwrap_or_else(|error| {
            self.failed.get_or_insert(error);
            false
        })
    }

    fn facts(&mut self, path: &str) -> Rc<FileFacts> {
        self.resolver
            .facts(path, self.symbols)
            .unwrap_or_else(|error| {
                self.failed.get_or_insert(error);
                Rc::default()
            })
    }
}

fn named<'a>(
    language: Language,
    name: &str,
    symbols: &'a [SymbolEntry],
    lookup: &LookupIndex,
) -> impl Iterator<Item = &'a SymbolEntry> {
    lookup
        .invocable_by_name
        .get(&(language, name.to_owned()))
        .into_iter()
        .flatten()
        .map(|&index| &symbols[index])
}
