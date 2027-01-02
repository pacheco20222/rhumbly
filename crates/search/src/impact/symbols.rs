use super::{Definition, Evidence, ImpactError, ImpactReport, markers};
use crate::{calls::FILE_DEFINITION_CAP, deadline::Deadline};
use rhumbly_adapters::{
    ContractShape, ContractShapes, ExtractLimits, extract_contracts, extractor_for,
};
use rhumbly_core::{
    ByteRange, ContentHash, ExtractedSymbol, ExtractionStatus, Language, RelativePath,
};
use rhumbly_store::{CallDefinition, CallSnapshot, ExtractionState, StoreError, SymbolCandidate};
use std::sync::Arc;
mod classify;
pub(super) use classify::{ChangeRef, classify, is_type};

pub(super) struct Source<'a> {
    pub path: &'a RelativePath,
    pub revision: &'a str,
    pub bytes: &'a [u8],
    pub hash: ContentHash,
    /// CRLF in `bytes` is Git's line-ending conversion, not content.
    pub crlf_checkout: bool,
}

pub(super) struct Declaration {
    pub row: CallDefinition,
    pub fact: Definition,
    range: ByteRange,
    contract: Option<Arc<ContractShape>>,
    pub marked_test: bool,
}

pub(super) struct Declarations {
    pub items: Vec<Declaration>,
    pub script_cases: Vec<(ByteRange, String)>,
    complete: bool,
    /// Compare declaration bytes with CRLF read as LF.
    crlf_checkout: bool,
}

impl Declarations {
    pub(super) fn empty() -> Self {
        Self {
            items: Vec::new(),
            script_cases: Vec::new(),
            complete: true,
            crlf_checkout: false,
        }
    }
}

pub(super) fn read(
    source: &Source<'_>,
    language: Language,
    snapshot: Option<&CallSnapshot<'_>>,
    deadline: Deadline,
    report: &mut ImpactReport,
) -> Result<Declarations, ImpactError> {
    let mut limits = ExtractLimits::default();
    limits.timeout = limits.timeout.min(deadline.remaining());
    let (extraction, contracts) =
        match extract_contracts(language, source.bytes, &limits, source.crlf_checkout) {
            Ok(result) => result,
            Err(rhumbly_adapters::AdapterError::Timeout) if deadline.expired() => {
                return Ok(unavailable(report, "query_timeout"));
            }
            Err(_) => return Ok(unavailable(report, "extraction_failed")),
        };
    if extraction.dynamic_calls > 0 {
        report.note("dynamic_calls_in_changed_files");
    }
    if extraction.unsupported_calls > 0 {
        report.note("unsupported_calls_in_changed_files");
    }
    let complete = extraction.status == ExtractionStatus::Ok;
    if !complete {
        report.truncate("partial_extraction");
    }
    let markers = markers::supports_markers(language, source.path)
        .then(|| markers::parse(language, source.bytes, deadline))
        .and_then(|result| match result {
            Ok(markers) => Some(markers),
            Err(_) => {
                report.truncate("test_markers_unavailable");
                None
            }
        });
    let (script_cases, cases_complete) = markers.as_ref().map_or_else(
        || (Vec::new(), true),
        |markers| markers.script_cases(deadline.remaining()),
    );
    if !cases_complete {
        report.truncate("test_markers_unavailable");
    }
    if let Some(snapshot) = snapshot.filter(|_| complete) {
        match snapshot.file_definitions(source.path, language, FILE_DEFINITION_CAP) {
            Ok(scan)
                if !scan.cap_hit
                    && scan.invalid == 0
                    && (!scan.definitions.is_empty()
                        || snapshot.coverage.get(&language).is_some_and(|counts| {
                            counts.partial + counts.failed + counts.missing() == 0
                        }))
                    && scan.definitions.iter().all(|row| {
                        row.symbol.file_hash == source.hash && row.status == ExtractionState::Ok
                    }) =>
            {
                let mut declarations = from_rows(
                    source,
                    language,
                    scan.definitions,
                    contracts,
                    markers.as_ref(),
                    report,
                );
                declarations.script_cases = script_cases;
                return Ok(declarations);
            }
            Err(StoreError::Interrupted) => return Ok(unavailable(report, "query_timeout")),
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
    }
    let extractor = extractor_for(language);
    let rows = extraction
        .symbols
        .into_iter()
        .enumerate()
        .map(|(ordinal, symbol)| {
            extracted_row(
                source,
                extractor.id().as_str(),
                language,
                complete,
                ordinal,
                symbol,
            )
        });
    let mut declarations = from_rows(source, language, rows, contracts, markers.as_ref(), report);
    declarations.complete &= complete;
    declarations.script_cases = script_cases;
    Ok(declarations)
}

pub(super) fn extracted_row(
    source: &Source<'_>,
    extractor: &str,
    language: Language,
    complete: bool,
    ordinal: usize,
    symbol: ExtractedSymbol,
) -> CallDefinition {
    CallDefinition {
        extraction_id: -1,
        ordinal: ordinal as u32,
        status: if complete {
            ExtractionState::Ok
        } else {
            ExtractionState::Partial
        },
        symbol: SymbolCandidate {
            path: source.path.clone(),
            file_hash: source.hash,
            kind: symbol.kind,
            name: symbol.name,
            container: symbol.container,
            range: Some(symbol.range),
            name_range: Some(symbol.name_range),
            extractor: extractor.to_owned(),
            language: language.as_str().to_owned(),
        },
        extension_receiver: symbol.extension_receiver,
        value_type: symbol.value_type,
        param_min: symbol.param_min.and_then(|value| u8::try_from(value).ok()),
        param_max: symbol.param_max.and_then(|value| u8::try_from(value).ok()),
        type_arity: symbol.type_arity.and_then(|value| u8::try_from(value).ok()),
        owner_type_arity: None,
    }
}

fn unavailable(report: &mut ImpactReport, detail: &'static str) -> Declarations {
    report.truncate(detail);
    Declarations {
        items: Vec::new(),
        script_cases: Vec::new(),
        complete: false,
        crlf_checkout: false,
    }
}

fn from_rows(
    source: &Source<'_>,
    language: Language,
    rows: impl IntoIterator<Item = CallDefinition>,
    contracts: ContractShapes,
    markers: Option<&rhumbly_adapters::TestMarkers<'_>>,
    report: &mut ImpactReport,
) -> Declarations {
    let mut found = Declarations::empty();
    found.crlf_checkout = source.crlf_checkout;
    for row in rows {
        let symbol = &row.symbol;
        let Some(range) = symbol
            .range
            .filter(|range| range.end() <= source.bytes.len() as u64)
        else {
            found.complete = false;
            report.truncate("invalid_definition_range");
            continue;
        };
        let qualified_name = match &symbol.container {
            Some(container) => format!("{container}.{}", symbol.name),
            None => symbol.name.clone(),
        };
        let fact = Definition {
            path: source.path.clone(),
            name: symbol.name.clone(),
            qualified_name,
            symbol_kind: symbol.kind,
            language: language.as_str(),
            provenance: Evidence::new(source.revision, source.hash, range, &symbol.extractor),
        };
        let contract = contracts.get(&(range.start(), range.end())).cloned();
        if contract.is_none() {
            report.truncate("missing_contract_syntax");
        }
        found.items.push(Declaration {
            row,
            fact,
            range,
            contract,
            marked_test: markers.is_some_and(|markers| markers.has(range)),
        });
    }
    found
        .items
        .sort_by_key(|item| (item.range.start(), std::cmp::Reverse(item.range.end())));
    found
}
