use crate::{MAX_BUDGET_BYTES, bounded, output::Output};
use clap::Args;
use rhumbly_adapters::{lsp_live::read_workspace_file, syntax_tree::syntax_nodes};
use rhumbly_core::{RelativePath, language_for_path};
use serde_json::json;
use std::{io::Write, path::Path};

#[derive(Args)]
pub(crate) struct AstArgs {
    /// Repository-relative source path.
    #[arg(value_parser = crate::path_arg::portable_path)]
    path: String,
    /// Start of the selected half-open range, or a point if supplied alone.
    #[arg(long)]
    byte_offset: Option<usize>,
    /// End of the selected half-open range.
    #[arg(long, requires = "byte_offset")]
    end_offset: Option<usize>,
    /// Maximum syntax depth below the file root.
    #[arg(long, default_value_t = 16, value_parser = |s: &str| bounded(s, 64))]
    depth: usize,
    /// Byte budget for the complete result.
    #[arg(long, default_value_t = 16_384, value_parser = |s: &str| bounded(s, MAX_BUDGET_BYTES))]
    budget: usize,
}

impl AstArgs {
    pub(crate) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let workspace = rhumbly_workspace::discover(repo)?;
        let path = RelativePath::new(self.path)?;
        let language = language_for_path(&path)
            .ok_or_else(|| anyhow::anyhow!("unsupported syntax language"))?;
        let source = read_workspace_file(&workspace.root, &path, 1024 * 1024)?;
        let start = self.byte_offset.unwrap_or(0);
        let end = self.end_offset.or(self.byte_offset).unwrap_or(source.len());
        anyhow::ensure!(
            start <= end && source.is_char_boundary(start) && source.is_char_boundary(end),
            "invalid UTF-8 byte range"
        );
        let (nodes, truncated) =
            syntax_nodes(language, source.as_bytes(), start, end, self.depth, 4096)?;
        let mut report = json!({
            "schema": "rhumbly.ast.v1",
            "path": path.as_str(),
            "language": language.as_str(),
            "revision": workspace.revision.as_ref().map_or("worktree", |rev| rev.as_str()),
            "file_hash": blake3::hash(source.as_bytes()).to_hex().as_str(),
            "extractor": rhumbly_adapters::extractor_for(language).id().as_str(),
            "certainty": "explicit",
            "truncated": false,
            "nodes": [],
        });
        // All formats use compact JSON so nested syntax can be consumed without losing range data.
        let mut remaining = self
            .budget
            .checked_sub(serde_json::to_vec(&report)?.len() + 1)
            .ok_or_else(|| anyhow::anyhow!("AST byte budget cannot fit result metadata"))?;
        let mut packed = Vec::new();
        let count = nodes.len();
        for node in nodes {
            let node = serde_json::to_value(node)?;
            let cost = serde_json::to_vec(&node)?.len() + usize::from(!packed.is_empty());
            if cost > remaining {
                break;
            }
            remaining -= cost;
            packed.push(node);
        }
        report["truncated"] = json!(truncated || packed.len() < count);
        report["nodes"] = json!(packed);
        let mut bytes = serde_json::to_vec(&report)?;
        bytes.push(b'\n');
        output.write_encoded(&bytes)
    }
}
