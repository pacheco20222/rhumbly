use super::{
    Dependent, FILES_NOT_COMPARED, FileChange, ImpactPath, ImpactReport, ImpactTest,
    MAX_EVIDENCE_BYTES, NO_CHANGES, Presentation, SCHEMA, SymbolChange, TestReason, TypeUsage,
    Uncertainty, file_set_incomplete,
};
use crate::impact::{AffectedContract, ContractChange, ImpactError, TestRecommendation};
use rhumbly_core::{Certainty, Freshness, Revision};
use serde::Serialize;
use std::collections::BTreeSet;

impl ImpactReport {
    pub(in crate::impact) fn new(
        base_revision: Revision,
        budget: usize,
    ) -> Result<Self, ImpactError> {
        let mut report = Self {
            schema: SCHEMA,
            notices: Vec::new(),
            base_revision,
            generation: None,
            freshness: Freshness::Unavailable,
            changed_files: Vec::new(),
            changed_symbols: Vec::new(),
            affected_contracts: Vec::new(),
            test_recommendation: TestRecommendation::new(),
            dependents: Vec::new(),
            tests: Vec::new(),
            type_usages: Vec::new(),
            uncertainty: BTreeSet::new(),
            used: 0,
            presentation: Presentation::default(),
            omitted_dependents: 0,
            omitted_tests: 0,
            budget,
            limit: crate::DEFAULT_LIMIT,
            depth: 1,
            deeper_callers: false,
            file_set_partial: false,
            uncompared: false,
        };
        report.used = serde_json::to_vec(&report)?.len() + 1;
        Ok(report)
    }

    pub(in crate::impact) fn mark_file_set_partial(&mut self) {
        self.file_set_partial = true;
    }

    /// A symlink, submodule, or tracked file that is ignored or secret was not compared.
    pub(in crate::impact) fn mark_uncompared(&mut self) {
        self.uncompared = true;
    }

    /// Why a finished working-tree comparison reports no changed file, or `None` when it found
    /// one or stopped early. Index coverage does not matter: it is independent of file equality.
    pub(in crate::impact) fn unchanged_reason(&self) -> Option<&'static str> {
        if !self.changed_files.is_empty()
            || self.file_set_partial
            || file_set_incomplete(&self.uncertainty)
        {
            return None;
        }
        Some(if self.uncompared {
            FILES_NOT_COMPARED
        } else {
            NO_CHANGES
        })
    }

    pub(in crate::impact) fn marker_scan_complete(&self) -> bool {
        !self.file_set_partial && !self.uncompared && !file_set_incomplete(&self.uncertainty)
    }

    pub(in crate::impact) fn note(&mut self, reason: &'static str) {
        self.uncertainty.insert(Uncertainty {
            reason,
            detail: None,
        });
    }

    pub(in crate::impact) fn truncate(&mut self, detail: &'static str) {
        self.uncertainty.insert(Uncertainty {
            reason: "truncated",
            detail: Some(detail),
        });
    }

    pub(in crate::impact) fn file(&mut self, value: FileChange) -> Result<bool, ImpactError> {
        if !self.charge(&value)? {
            return Ok(false);
        }
        self.changed_files.push(value);
        Ok(true)
    }

    pub(in crate::impact) fn symbol(&mut self, value: SymbolChange) -> Result<bool, ImpactError> {
        if let Some(kind) = value
            .contract_change
            .filter(|kind| *kind != ContractChange::BodyOnly)
        {
            let contract = AffectedContract::new(&value.definition, kind, value.kind);
            self.test_recommendation
                .require_full_suite(if kind == ContractChange::ContractAdded {
                    "contract_added"
                } else {
                    "contract_breaking_change"
                });
            if self.charge(&contract)? {
                self.affected_contracts.push(contract);
            }
        }
        if !self.charge(&value)? {
            return Ok(false);
        }
        self.changed_symbols.push(value);
        Ok(true)
    }

    pub(in crate::impact) fn usage(&mut self, value: TypeUsage) -> Result<bool, ImpactError> {
        if !self.charge(&value)? {
            return Ok(false);
        }
        self.type_usages.push(value);
        Ok(true)
    }

    pub(in crate::impact) fn changed_test(&mut self, symbol: &SymbolChange) {
        if self.dependents.len() >= self.limit {
            self.truncate("dependents_limit");
            self.omitted_tests += 1;
            self.omitted_dependents += 1;
            return;
        }
        let definition = &symbol.definition;
        self.dependent(
            Dependent {
                key: 0,
                path: definition.path.clone(),
                name: definition.name.clone(),
                provenance: definition.provenance.clone(),
                certainty: Certainty::Explicit,
                impact_paths: vec![ImpactPath {
                    changed_symbol: symbol.clone(),
                    links: Vec::new(),
                    certainty: Certainty::Explicit,
                }],
            },
            Some(TestReason::Marker),
        );
    }

    pub(in crate::impact) fn dependent(
        &mut self,
        mut value: Dependent,
        reason: Option<TestReason>,
    ) {
        value.key = self.dependents.len();
        if let Some(reason) = reason {
            self.tests.push(ImpactTest {
                dependent_key: value.key,
                reason,
            });
        }
        self.dependents.push(value);
    }

    fn charge(&mut self, item: &impl Serialize) -> Result<bool, ImpactError> {
        let cost = serde_json::to_vec(item)?.len() + 1;
        if self.used + cost > MAX_EVIDENCE_BYTES {
            self.truncate("impact_evidence_cap");
            return Ok(false);
        }
        self.used += cost;
        Ok(true)
    }
}
