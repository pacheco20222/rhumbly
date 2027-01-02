use super::{Output, OutputFormat};
use rhumbly_search::impact::AffectedTests;
use std::io::Write;

impl<W: Write> Output<W> {
    pub(crate) fn affected(&mut self, report: &AffectedTests, budget: usize) -> anyhow::Result<()> {
        let mut bytes = match self.format {
            OutputFormat::Compact => report.compact().into_bytes(),
            OutputFormat::Json if !self.compact_json => {
                let pretty = serde_json::to_vec_pretty(report)?;
                if pretty.len() < budget {
                    pretty
                } else {
                    serde_json::to_vec(report)?
                }
            }
            OutputFormat::Json | OutputFormat::Jsonl => serde_json::to_vec(report)?,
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
