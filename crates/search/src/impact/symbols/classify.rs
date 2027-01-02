use super::{Declaration, Declarations};
use crate::impact::{Change, ContractChange, SymbolChange, contracts};
use rhumbly_core::{ByteRange, SymbolKind};
use rhumbly_workspace::git::lf_line_endings;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, VecDeque},
};

pub(in crate::impact) struct ChangeRef<'a> {
    pub kind: Change,
    pub declaration: &'a Declaration,
    pub source: &'a [Declaration],
    context: Option<&'a Declaration>,
    contract_change: Option<ContractChange>,
}

impl ChangeRef<'_> {
    pub(in crate::impact) fn fact(&self) -> SymbolChange {
        SymbolChange {
            kind: self.kind,
            contract_change: self.contract_change,
            definition: self.declaration.fact.clone(),
            context: self.context.map(|context| context.fact.clone()),
        }
    }
}

pub(in crate::impact) fn classify<'a>(
    before: &'a Declarations,
    after: &'a Declarations,
    hunks: &[crate::impact::Hunk],
    before_bytes: &[u8],
    after_bytes: &[u8],
) -> impl Iterator<Item = ChangeRef<'a>> {
    // Only the worktree side can carry converted line endings.
    let worktree = |declaration| {
        let exact = bytes(declaration, after_bytes);
        if after.crlf_checkout {
            lf_line_endings(exact)
        } else {
            Cow::Borrowed(exact)
        }
    };
    let pairs = pair(&before.items, &after.items, before_bytes, worktree);
    let modified: Vec<_> = pairs
        .iter()
        .enumerate()
        .map(|(index, old)| {
            old.is_some_and(|old| {
                *bytes(&before.items[old], before_bytes) != *worktree(&after.items[index])
                    || before.items[old].marked_test != after.items[index].marked_test
            })
        })
        .collect();
    let changed: Vec<_> = pairs
        .iter()
        .zip(&modified)
        .map(|(old, modified)| *modified || old.is_none() && before.complete)
        .collect();
    let affected = innermost(&after.items, hunks, &changed);
    let used: BTreeSet<_> = pairs.iter().flatten().copied().collect();
    let current = after
        .items
        .iter()
        .enumerate()
        .filter_map(move |(index, declaration)| {
            let (kind, previous) = match pairs[index] {
                None if before.complete => (Change::Added, None),
                Some(old) if modified[index] => {
                    (Change::Modified, before.items[old].contract.as_deref())
                }
                _ => return None,
            };
            let contract = contracts::classify(
                kind,
                previous,
                declaration.contract.as_deref(),
                (before_bytes, after_bytes),
                after.crlf_checkout,
            );
            if kind == Change::Modified
                && !affected.contains(&index)
                && !matches!(
                    contract,
                    Some(ContractChange::SignatureChanged | ContractChange::VisibilityChanged)
                )
            {
                return None;
            }
            Some(change(kind, declaration, &after.items, contract))
        });
    let deleted = before
        .items
        .iter()
        .enumerate()
        .filter(move |(index, _)| after.complete && !used.contains(index))
        .map(|(_, declaration)| {
            let contract = contracts::classify(
                Change::Deleted,
                declaration.contract.as_deref(),
                None,
                (before_bytes, after_bytes),
                false,
            );
            change(Change::Deleted, declaration, &before.items, contract)
        });
    current.chain(deleted)
}

fn change<'a>(
    kind: Change,
    declaration: &'a Declaration,
    source: &'a [Declaration],
    contract_change: Option<ContractChange>,
) -> ChangeRef<'a> {
    let context = source
        .iter()
        .rev()
        .find(|item| is_type(item.fact.symbol_kind) && contains(item.range, declaration.range))
        .or_else(|| {
            // Rust impl blocks sit outside their type's declaration range.
            let container = declaration.row.symbol.container.as_deref()?;
            source.iter().find(|item| {
                is_type(item.fact.symbol_kind) && item.fact.qualified_name == container
            })
        });
    ChangeRef {
        kind,
        declaration,
        source,
        context,
        contract_change,
    }
}

pub(in crate::impact) fn is_type(kind: SymbolKind) -> bool {
    SymbolKind::BASE_TYPES.contains(&kind)
        || matches!(kind, SymbolKind::Union | SymbolKind::TypeAlias)
}

fn contains(outer: ByteRange, inner: ByteRange) -> bool {
    outer != inner && outer.start() <= inner.start() && inner.end() <= outer.end()
}

fn intersects(symbol: ByteRange, hunk: crate::impact::Range) -> bool {
    symbol.start() < hunk.end && hunk.start < symbol.end()
}

fn innermost(
    symbols: &[Declaration],
    hunks: &[crate::impact::Hunk],
    changed: &[bool],
) -> BTreeSet<usize> {
    let mut owners: Vec<Vec<usize>> = vec![Vec::new(); hunks.len()];
    let mut unseen = Vec::new();
    for (index, symbol) in symbols
        .iter()
        .enumerate()
        .filter(|(index, _)| changed[*index])
    {
        let start = hunks.partition_point(|hunk| hunk.after.end <= symbol.range.start());
        let mut touched = false;
        for (hunk, owners) in hunks[start..].iter().zip(&mut owners[start..]) {
            if hunk.after.start >= symbol.range.end() {
                break;
            }
            if intersects(symbol.range, hunk.after) {
                while owners
                    .last()
                    .is_some_and(|&older| contains(symbols[older].range, symbol.range))
                {
                    owners.pop();
                }
                owners.push(index);
                touched = true;
            }
        }
        if !touched {
            unseen.push(index);
        }
    }
    // Diff caps can leave changed declarations without a hunk. Declaration
    // bytes still establish the change, and containment supplies the fallback.
    let fallback = unseen.into_iter().filter(|&index| {
        symbols[index + 1..]
            .iter()
            .zip(&changed[index + 1..])
            .take_while(|(item, _)| item.range.start() < symbols[index].range.end())
            .all(|(item, changed)| !*changed || !contains(symbols[index].range, item.range))
    });
    owners.into_iter().flatten().chain(fallback).collect()
}

type Identity<'a> = (&'static str, &'a str, &'a str);

fn identity(decl: &Declaration) -> Identity<'_> {
    (
        decl.fact.language,
        decl.fact.symbol_kind.as_str(),
        &decl.fact.qualified_name,
    )
}

fn bytes<'a>(decl: &Declaration, source: &'a [u8]) -> &'a [u8] {
    source
        .get(decl.range.start() as usize..decl.range.end() as usize)
        .unwrap_or_default()
}

/// First pair byte-identical overloads, then pair remaining declarations by source order.
fn pair<'a>(
    before: &'a [Declaration],
    after: &'a [Declaration],
    old: &'a [u8],
    new: impl Fn(&'a Declaration) -> Cow<'a, [u8]>,
) -> Vec<Option<usize>> {
    let mut exact = BTreeMap::<_, VecDeque<_>>::new();
    for (index, decl) in before.iter().enumerate() {
        exact
            .entry((identity(decl), Cow::Borrowed(bytes(decl, old))))
            .or_default()
            .push_back(index);
    }
    let mut pairs: Vec<_> = after
        .iter()
        .map(|decl| {
            exact
                .get_mut(&(identity(decl), new(decl)))
                .and_then(VecDeque::pop_front)
        })
        .collect();
    let mut remaining = BTreeMap::<_, Vec<_>>::new();
    for ((identity, _), indices) in exact {
        remaining.entry(identity).or_default().extend(indices);
    }
    let mut remaining: BTreeMap<_, VecDeque<_>> = remaining
        .into_iter()
        .map(|(key, mut values)| {
            values.sort_unstable();
            (key, values.into())
        })
        .collect();
    for (decl, slot) in after.iter().zip(&mut pairs) {
        if slot.is_none() {
            *slot = remaining
                .get_mut(&identity(decl))
                .and_then(VecDeque::pop_front);
        }
    }
    pairs
}

#[cfg(test)]
#[path = "classify_tests.rs"]
mod tests;
