//! Shared receiver evidence for incoming and outgoing call links.

mod arity;
mod hierarchy;
mod imported;
mod linking;
mod members;
mod method_value;
mod module_path;
mod own;
mod owners;
mod plain;
mod policy;
mod rust;
mod typed;
mod written_class;

use super::{CandidateTarget, folds_case, invocable, state::State};
use crate::symbols::SymbolHit;
pub(super) use linking::{
    Site, names_other_type, proven_elsewhere, qualifier_admits, renamed, through_alias,
};
pub(super) use method_value::reaches_method;
pub(super) use owners::Owners;
use policy::Targets;
use rhumbly_core::{Language, ReceiverKind, ReferenceKind, RelativePath};
use rhumbly_store::{CallDefinition, DefinitionScan, StoreError, StoredReference};
use std::{collections::BTreeMap, rc::Rc};

#[derive(Default)]
pub(super) struct TargetCache {
    rows: BTreeMap<(String, Language), Rc<DefinitionScan>>,
}

impl TargetCache {
    pub(super) fn rows(
        &mut self,
        state: &mut State<'_, '_>,
        name: &str,
        language: Language,
    ) -> Result<Option<Rc<DefinitionScan>>, StoreError> {
        let key = (name.to_owned(), language);
        if let Some(rows) = self.rows.get(&key) {
            return Ok(Some(Rc::clone(rows)));
        }
        let cap = state.limits().count_cap;
        let found = state.snapshot.definitions(
            &invocable(name, folds_case(language)),
            Some(language),
            cap + 1,
        );
        let Some(scan) = state.guard(found)? else {
            return Ok(None);
        };
        if !state.charge_lookup(
            name.len() + scan.definitions.iter().map(definition_bytes).sum::<usize>(),
        ) {
            return Ok(None);
        }
        state.note_lookup(scan.cap_hit, "target_cap", scan.omitted_paths, scan.invalid);
        let scan = Rc::new(scan);
        self.rows.insert(key, Rc::clone(&scan));
        Ok(Some(scan))
    }
}

fn definition_bytes(definition: &CallDefinition) -> usize {
    let symbol = &definition.symbol;
    std::mem::size_of::<CallDefinition>()
        + symbol.name.len()
        + symbol.container.as_ref().map_or(0, String::len)
        + symbol.path.as_str().len()
        + symbol.language.len()
        + symbol.extractor.len()
        + definition
            .extension_receiver
            .as_ref()
            .map_or(0, String::len)
        + definition.value_type.as_ref().map_or(0, String::len)
}

fn same(left: Option<&str>, right: Option<&str>, fold: bool) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left == right || fold && left.eq_ignore_ascii_case(right),
        _ => false,
    }
}

pub(super) fn needs_definitions(reference: &StoredReference, language: Language) -> bool {
    uses_receiver_evidence(reference, language)
        || (reference.receiver == ReceiverKind::None && reference.plain_scope.is_some())
        || reference.import_ordinal.is_some()
        || module_qualifier(reference, language).is_some()
        || language != Language::Rust && reference.argument_count.is_some()
}

/// The path written before a Rust call, as in `names::source_text()`.
fn module_qualifier(reference: &StoredReference, language: Language) -> Option<&str> {
    (language == Language::Rust
        && reference.kind == ReferenceKind::Call
        && reference.receiver == ReceiverKind::Path)
        .then_some(reference.qualifier.as_deref())
        .flatten()
}

pub(super) fn uses_receiver_evidence(reference: &StoredReference, language: Language) -> bool {
    match reference.receiver {
        ReceiverKind::SelfLike | ReceiverKind::SuperLike => true,
        ReceiverKind::None => language == Language::CSharp,
        ReceiverKind::Expression => {
            reference.receiver_type.is_some() || reference.receiver_path.is_some()
        }
        ReceiverKind::Path => reference.receiver_class.is_some(),
    }
}

/// Both traversal directions use the same receiver selection and arity post-filter.
pub(super) struct Selection<'a> {
    targets: Targets<'a>,
    arity: arity::Filter,
}

impl Selection<'_> {
    pub(super) fn allows(&self, definition: &CallDefinition) -> bool {
        self.targets.allows(definition) && self.arity.allows(definition)
    }

    /// The receiver's class is unknown, so the method name alone links to nothing.
    pub(super) fn receiver_unknown(&self) -> bool {
        matches!(self.targets, Targets::UnknownReceiver)
    }

    fn reaches_any(&self, scan: &DefinitionScan) -> bool {
        scan.definitions
            .iter()
            .any(|definition| self.allows(definition))
    }

    pub(super) fn target(&self, definition: SymbolHit) -> CandidateTarget {
        self.targets.target(definition)
    }
}

/// A historical or unpublished root has no current indexed receiver identity. A method value
/// still needs its written type, because its name alone is no evidence of a method.
pub(super) fn name_only(
    reference: &StoredReference,
    enclosing: Option<&CallDefinition>,
) -> Selection<'static> {
    let targets = if reference.kind == ReferenceKind::MethodValue {
        method_value::written_owner(reference, enclosing)
    } else if typed::unknown_receiver(reference) {
        Targets::UnknownReceiver
    } else {
        Targets::Name
    };
    Selection {
        targets,
        arity: arity::Filter::Disabled,
    }
}

pub(super) fn narrow<'a>(
    state: &mut State<'_, '_>,
    owners: &mut Owners,
    reference: &'a StoredReference,
    call_path: &'a RelativePath,
    language: Language,
    enclosing: Option<&CallDefinition>,
    scan: Option<&DefinitionScan>,
) -> Result<Selection<'a>, StoreError> {
    let definitions = scan.map_or(&[][..], |scan| scan.definitions.as_slice());
    let mut targets = receiver_targets(
        state, owners, reference, call_path, language, enclosing, scan,
    )?;
    if reference.kind == ReferenceKind::MethodValue {
        targets = method_value::require_evidence(state, reference, language, targets)?;
    }
    // A truncated scan may hide an unknown candidate that the filter would have kept.
    let arity =
        if scan.is_some_and(|scan| !scan.cap_hit && scan.omitted_paths == 0 && scan.invalid == 0) {
            arity::select(state, owners, reference, language, &targets, definitions)?
        } else {
            arity::Filter::Disabled
        };
    Ok(Selection { targets, arity })
}

fn receiver_targets<'a>(
    state: &mut State<'_, '_>,
    owners: &mut Owners,
    reference: &'a StoredReference,
    call_path: &'a RelativePath,
    language: Language,
    enclosing: Option<&CallDefinition>,
    scan: Option<&DefinitionScan>,
) -> Result<Targets<'a>, StoreError> {
    if reference.kind == ReferenceKind::MacroCall {
        return Ok(Targets::Macro {
            receiver: reference.receiver,
            qualifier: reference.qualifier.as_deref(),
        });
    }
    if reference.import_ordinal.is_some() {
        let targets = imported::policy(state, owners, reference, call_path, language, scan)?;
        if !matches!(targets, Targets::Name) || language == Language::Go {
            return Ok(targets);
        }
    }
    let definitions = scan.map_or(&[][..], |scan| scan.definitions.as_slice());
    if let Some(qualifier) = module_qualifier(reference, language) {
        let place = (call_path, reference.range.start());
        return module_path::policy(state, owners, place, qualifier, &reference.name);
    }
    if reference.receiver == ReceiverKind::None && language != Language::CSharp {
        return plain::policy(state, owners, reference, call_path, language, scan);
    }
    if !uses_receiver_evidence(reference, language) {
        return Ok(Targets::Name);
    }
    match (language, reference.receiver) {
        (Language::Rust, _) => rust::policy(state, owners, reference, enclosing, definitions),
        (_, ReceiverKind::Path) => written_class::policy(
            state,
            &mut owners.hierarchy,
            reference,
            language,
            definitions,
        ),
        (_, ReceiverKind::Expression) => {
            typed::expression_policy(state, owners, reference, language, enclosing, definitions)
        }
        _ => own::policy(state, owners, reference, language, enclosing, definitions),
    }
}

/// Whether a call with this receiver and dot-separated path qualifier can reach a definition
/// in `container`. Only a path receiver is compared, by the last segment of each side, with
/// ASCII case folding when `fold` is set; every other receiver is not excluded.
pub fn path_qualifier_allows(
    receiver: ReceiverKind,
    qualifier: Option<&str>,
    container: Option<&str>,
    fold: bool,
) -> bool {
    if receiver != ReceiverKind::Path {
        return true;
    }
    match (
        qualifier.and_then(last_segment),
        container.and_then(last_segment),
    ) {
        (Some(qualifier), Some(container)) => {
            qualifier == container || fold && qualifier.eq_ignore_ascii_case(container)
        }
        _ => false,
    }
}

/// The namespace part of a type's dot-separated qualified name; None when it has none.
fn namespace_of(qualified_type: &str) -> Option<&str> {
    qualified_type
        .rsplit_once('.')
        .map(|(namespace, _)| namespace)
}

/// Whether a type with this namespace is declared in the global namespace (PHP: no `namespace`).
fn in_global_namespace(namespace: Option<&str>) -> bool {
    namespace.is_none()
}

fn last_segment(text: &str) -> Option<&str> {
    text.rsplit('.').next()
}
