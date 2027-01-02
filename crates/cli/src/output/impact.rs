use super::{Output, OutputFormat, traces::ObservedSection};
use rhumbly_search::impact::ImpactReport;
use rhumbly_store::ObservationList;
use serde::Serialize;
use std::io::Write;

#[derive(Serialize)]
struct ImpactFields<'a> {
    #[serde(flatten)]
    report: &'a ImpactReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    observed: Option<ObservedSection<'a>>,
}

impl<W: Write> Output<W> {
    pub(crate) fn impact(
        &mut self,
        report: &ImpactReport,
        observed: &ObservationList,
        budget: usize,
    ) -> anyhow::Result<()> {
        let compact = matches!(self.format, OutputFormat::Compact)
            .then(|| report.compact())
            .transpose()?;
        let report_size = match &compact {
            Some(text) => text.len() + 1,
            None => serde_json::to_vec(report)?.len() + 1,
        };
        let section = ObservedSection::new(
            observed,
            budget.saturating_sub(report_size.saturating_add(128)),
        )?;
        let section = (!section.is_empty()).then_some(section);
        let fields = ImpactFields {
            report,
            observed: section,
        };
        let mut bytes = match self.format {
            OutputFormat::Compact => {
                let mut text = compact.unwrap_or_default();
                if let Some(observed) = fields.observed.as_ref() {
                    let observations = observed.compact();
                    if text.len() + observations.len() + 2 <= budget {
                        text.push('\n');
                        text.push_str(&observations);
                    }
                }
                text.into_bytes()
            }
            OutputFormat::Json if !self.compact_json => {
                let pretty = serde_json::to_vec_pretty(&fields)?;
                if pretty.len() < budget {
                    pretty
                } else {
                    serde_json::to_vec(&fields)?
                }
            }
            OutputFormat::Json | OutputFormat::Jsonl => serde_json::to_vec(&fields)?,
        };
        bytes.push(b'\n');
        anyhow::ensure!(
            bytes.len() <= budget,
            "impact byte budget cannot fit the report"
        );
        self.writer.write_all(&bytes)?;
        self.writer.flush()?;
        Ok(())
    }
}
