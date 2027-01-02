use super::{DiagnosticsArgs, MAX_RESULTS, Report, daemon_route, likely_false, outcome};
use crate::{Output, mcp::Session};
use anyhow::Context;
use rhumbly_core::Language;
use rhumbly_daemon::{DiagnosticsParams, ResponsePayload};
use rhumbly_workspace::Workspace;
use std::{io::Write, path::Path, time::Duration};

impl DiagnosticsArgs {
    pub(crate) fn run(
        self,
        repo: &Path,
        output: &mut Output<impl Write>,
        mcp: Option<&Session>,
    ) -> anyhow::Result<()> {
        let folder_sweep = !self.workspace
            && !self.changed
            && self.live.path.as_ref().is_some_and(|path| {
                rhumbly_workspace::discover(repo)
                    .ok()
                    .and_then(|ws| rhumbly_workspace::entry_presence(&ws.root, path).ok())
                    == Some(rhumbly_workspace::EntryPresence::Directory)
            });
        let workspace_sweep = self.workspace
            && (self.budget.is_some()
                || (self.live.path.is_none() && self.live.language.is_none()));
        if folder_sweep || (mcp.is_none() && (self.changed || workspace_sweep)) {
            return super::workspace_diagnostics::run(self, repo, output);
        }
        anyhow::ensure!(
            self.budget.is_none() || self.workspace || self.changed,
            "--budget requires --workspace, --changed, or a directory --path"
        );
        let (workspace, config, source) =
            self.live.prepare(repo, self.workspace, !self.workspace)?;
        let path = self.live.path.as_ref();
        let language = self.live.report_language();
        let format = output.format();
        let hide = self.hides_likely_false(format);
        // Left-out findings must not use up the limit, so fetch all of them first.
        let fetch_limit = if hide { MAX_RESULTS } else { self.live.limit };
        let mut result = match self.try_warm(&workspace, mcp, fetch_limit)? {
            Some(result) => result,
            None => {
                outcome::describe(self.query_cold(&workspace, config, source.as_deref()), None)?
            }
        };
        likely_false::finish_report(&mut result, self.live.limit, hide);
        outcome::emit(
            output,
            "rhumbly.diagnostics.v1",
            Report {
                path,
                language,
                revision: workspace.revision.as_ref(),
                operation: None,
                result,
            },
            |value| likely_false::render(value, format, hide),
        )
    }

    fn query_cold(
        &self,
        workspace: &Workspace,
        config: rhumbly_adapters::lsp_live::LspClientConfig,
        source: Option<&str>,
    ) -> anyhow::Result<serde_json::Value> {
        let max_message_bytes = config.limits.max_message_bytes;
        let mut client = self
            .live
            .connect(workspace, config, self.workspace, source)?;
        let mut result = if self.workspace {
            client.workspace_diagnostics()?
        } else {
            let doc_path = self.live.path.as_ref().context("--path is required")?;
            client.diagnostics(doc_path)?
        };
        let no_project = client.server_reported_no_project();
        self.live.finish(client, source, max_message_bytes)?;
        if let Some(severity) = self.severity {
            result
                .diagnostics
                .retain(|item| item.severity == severity.into());
        }
        Ok(rhumbly_daemon::annotate_lsp_result(
            serde_json::to_value(result)?,
            no_project,
        ))
    }

    fn try_warm(
        &self,
        workspace: &Workspace,
        mcp: Option<&Session>,
        limit: usize,
    ) -> anyhow::Result<Option<serde_json::Value>> {
        let params = DiagnosticsParams {
            path: self.live.path.as_ref().map(|p| p.as_str().to_owned()),
            language: self
                .live
                .language
                .map(|l| Language::from(l).as_str().to_owned()),
            workspace: self.workspace,
            allow_external_targets: self.live.allow_external_targets,
            severity: self.severity.map(Into::into),
            server: self.live.server.clone(),
            server_args: self.live.server_args.clone(),
            limit: Some(limit),
            timeout_ms: Some(self.live.timeout.saturating_mul(1000)),
        };
        daemon_route::route_lsp(
            workspace,
            Duration::from_secs(self.live.timeout),
            mcp,
            |client| client.diagnostics(params.clone()),
            |session, config| session.pool.execute_diagnostics(config, &params),
            |payload| match payload {
                ResponsePayload::Diagnostics { result } => Ok(result),
                _ => anyhow::bail!("unexpected daemon payload for diagnostics command"),
            },
        )
    }
}
