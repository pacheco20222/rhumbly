use super::{ImpactReport, added_or_deleted, file_set_incomplete, notice::Counts, rename_gap};
use crate::{
    BudgetFormat,
    impact::{ImpactError, affected::project_test, affected_tests, compact, recommendation},
};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(in crate::impact) enum Presentation {
    Impact(BudgetFormat),
    Affected(BudgetFormat),
}

impl Default for Presentation {
    fn default() -> Self {
        Self::Impact(BudgetFormat::Jsonl)
    }
}

impl ImpactReport {
    pub(in crate::impact) fn finish(mut self) -> Result<Self, ImpactError> {
        let totals = Counts::new(&self);
        let paths_before = added_or_deleted(&self.changed_files);
        let mut full_bytes = None;
        loop {
            if rename_gap(
                &self.changed_files,
                added_or_deleted(&self.changed_files) != paths_before
                    || self.file_set_partial
                    || file_set_incomplete(&self.uncertainty),
            ) {
                self.note("renames_not_detected");
            }
            recommendation::update(&mut self);
            self.set_notice(&totals, full_bytes);
            let bytes = self.rendered_bytes()?;
            if bytes <= self.budget {
                return Ok(self);
            }
            self.truncate("budget");
            // The complete report need not carry a budget notice at the larger size.
            full_bytes.get_or_insert(bytes);
            self.fit_budget(bytes - self.budget)?;
        }
    }

    fn rendered_bytes(&self) -> Result<usize, ImpactError> {
        let bytes = match self.presentation {
            Presentation::Impact(BudgetFormat::Compact) => self.compact()?.len(),
            Presentation::Impact(_) => serde_json::to_vec(self)?.len(),
            Presentation::Affected(BudgetFormat::Compact) => affected_tests(self)?.compact().len(),
            Presentation::Affected(_) => serde_json::to_vec(&affected_tests(self)?)?.len(),
        };
        Ok(bytes + 1)
    }

    fn fit_budget(&mut self, mut excess: usize) -> Result<(), ImpactError> {
        if matches!(self.presentation, Presentation::Affected(_)) {
            return self.fit_tests(excess);
        }
        let format = match self.presentation {
            Presentation::Impact(format) | Presentation::Affected(format) => format,
        };
        let test_keys: BTreeSet<_> = self.tests.iter().map(|test| test.dependent_key).collect();
        for index in (0..self.dependents.len()).rev() {
            if excess == 0 {
                break;
            }
            if !test_keys.contains(&self.dependents[index].key) {
                excess = excess.saturating_sub(remove(
                    &mut self.dependents,
                    index,
                    format,
                    compact::dependent,
                )?);
            }
        }
        while excess > 0 {
            excess = excess.saturating_sub(self.drop_last(format)?);
        }
        Ok(())
    }

    fn fit_tests(&mut self, mut excess: usize) -> Result<(), ImpactError> {
        while excess > 0 {
            let test = self
                .tests
                .pop()
                .ok_or(ImpactError::BudgetTooSmall(self.budget))?;
            self.omitted_tests += 1;
            let row = project_test(self, &test)?;
            let cost = match self.presentation {
                Presentation::Affected(BudgetFormat::Compact) => compact::test(&row).len(),
                _ => json_cost(&row, !self.tests.is_empty())?,
            };
            excess = excess.saturating_sub(cost);
        }
        Ok(())
    }

    fn drop_last(&mut self, format: BudgetFormat) -> Result<usize, ImpactError> {
        if let Some(index) = self.dependents.len().checked_sub(1) {
            let key = self.dependents[index].key;
            let mut cost = 0;
            if self
                .tests
                .last()
                .is_some_and(|test| test.dependent_key == key)
                && let Some(test) = self.tests.pop()
            {
                self.omitted_tests += 1;
                cost = match format {
                    BudgetFormat::Compact => compact::test(&project_test(self, &test)?).len(),
                    _ => json_cost(&test, !self.tests.is_empty())?,
                };
            }
            return Ok(cost + remove(&mut self.dependents, index, format, compact::dependent)?);
        }
        if let Some(index) = self.type_usages.len().checked_sub(1) {
            return remove(&mut self.type_usages, index, format, compact::usage);
        }
        if let Some(index) = self.changed_symbols.len().checked_sub(1) {
            return remove(&mut self.changed_symbols, index, format, compact::symbol);
        }
        if let Some(index) = self.affected_contracts.len().checked_sub(1) {
            return remove(
                &mut self.affected_contracts,
                index,
                format,
                compact::contract,
            );
        }
        let index = self
            .changed_files
            .len()
            .checked_sub(1)
            .ok_or(ImpactError::BudgetTooSmall(self.budget))?;
        remove(&mut self.changed_files, index, format, compact::file)
    }
}

fn remove<T: Serialize>(
    values: &mut Vec<T>,
    index: usize,
    format: BudgetFormat,
    compact: impl Fn(&T) -> String,
) -> Result<usize, ImpactError> {
    let value = values.remove(index);
    match format {
        BudgetFormat::Compact => Ok(compact(&value).len()),
        _ => json_cost(&value, !values.is_empty()),
    }
}

fn json_cost(value: &impl Serialize, comma: bool) -> Result<usize, ImpactError> {
    Ok(serde_json::to_vec(value)?.len() + usize::from(comma))
}
