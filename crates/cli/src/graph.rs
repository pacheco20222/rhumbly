use crate::{
    DEFAULT_LIMIT, bounded,
    output::{Output, OutputFormat},
    timeout_seconds,
};
use rhumbly_daemon::{
    DaemonCommand, GraphDirection, GraphMode, GraphParams, ResponsePayload, graph_view,
    render_graph_text,
};
use std::{io::Write, path::Path, time::Duration};

pub(crate) use rhumbly_daemon::{MAX_GRAPH_DEPTH as MAX_DEPTH, MAX_GRAPH_RESULTS as MAX_RESULTS};

#[derive(Clone, Copy, clap::ValueEnum)]
enum Mode {
    Summary,
    Schema,
    Aggregate,
    Neighborhood,
    Cycles,
    Health,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum DirectionArg {
    Outbound,
    Inbound,
    Both,
}

#[derive(Clone, Copy, clap::ValueEnum)]
#[value(rename_all = "snake_case")]
enum CertaintyArg {
    Unresolved,
    Candidate,
    Inferred,
    Explicit,
    VerifiedStatic,
}

#[derive(clap::Args)]
pub(super) struct GraphArgs {
    /// Graph view to return.
    #[arg(long, value_enum, default_value = "summary")]
    mode: Mode,
    /// Exact node ID, name, or qualified name for neighborhood expansion.
    #[arg(
        long,
        value_name = "ID_OR_NAME",
        required_if_eq("mode", "neighborhood")
    )]
    node: Option<String>,
    /// Direction of neighborhood expansion.
    #[arg(long, value_enum, default_value = "both")]
    direction: DirectionArg,
    /// Prefix depth, neighborhood radius, or maximum cycle length (defaults to 2, or 6 for cycles).
    #[arg(long, value_parser = |text: &str| bounded(text, MAX_DEPTH))]
    depth: Option<usize>,
    /// Maximum entries per result collection (defaults to 50, or 20 for cycles).
    #[arg(long, value_parser = |text: &str| bounded(text, MAX_RESULTS))]
    limit: Option<usize>,
    /// Filter by a repository-relative file, directory or glob.
    #[arg(long, value_parser = crate::path_arg::portable_path)]
    path: Option<String>,
    /// Minimum edge certainty.
    #[arg(long, value_enum)]
    min_certainty: Option<CertaintyArg>,
    /// Refuse stale snapshots or snapshots whose freshness cannot be verified.
    #[arg(long)]
    strict: bool,
    /// Query time limit in seconds. Report a failure if the deadline expires.
    #[arg(long = "timeout", value_name = "SECONDS", default_value_t = rhumbly_search::DEFAULT_TIMEOUT.as_secs(), value_parser = timeout_seconds)]
    seconds: u64,
}

impl GraphArgs {
    pub(super) fn run(self, repo: &Path, output: &mut Output<impl Write>) -> anyhow::Result<()> {
        let params = self.params();
        let timeout = Duration::from_millis(params.timeout_ms);
        let fields = match crate::daemon_route::read_graph_command(
            repo,
            timeout,
            DaemonCommand::Graph(params.clone()),
        )? {
            Some(ResponsePayload::Graph { fields }) => fields,
            Some(_) => anyhow::bail!("unexpected daemon payload for graph command"),
            None => graph_view(repo, &params)?,
        };
        let compact = if matches!(output.format(), OutputFormat::Compact) {
            render_graph_text(&fields)
        } else {
            String::new()
        };
        output.emit("rhumbly.graph.v1", fields, format_args!("{compact}"))
    }

    fn params(self) -> GraphParams {
        let cycles = matches!(self.mode, Mode::Cycles | Mode::Health);
        GraphParams {
            mode: match self.mode {
                Mode::Schema => GraphMode::Schema,
                Mode::Summary => GraphMode::Summary,
                Mode::Aggregate => GraphMode::Aggregate,
                Mode::Neighborhood => GraphMode::Neighborhood,
                Mode::Cycles => GraphMode::Cycles,
                Mode::Health => GraphMode::Health,
            },
            direction: match self.direction {
                DirectionArg::Outbound => GraphDirection::Outbound,
                DirectionArg::Inbound => GraphDirection::Inbound,
                DirectionArg::Both => GraphDirection::Both,
            },
            min_certainty: self.min_certainty.map(|certainty| {
                match certainty {
                    CertaintyArg::Unresolved => "unresolved",
                    CertaintyArg::Candidate => "candidate",
                    CertaintyArg::Inferred => "inferred",
                    CertaintyArg::Explicit => "explicit",
                    CertaintyArg::VerifiedStatic => "verified_static",
                }
                .to_owned()
            }),
            node: self.node,
            path: self.path,
            depth: self.depth.unwrap_or(if cycles { 6 } else { 2 }),
            limit: self
                .limit
                .unwrap_or(if cycles { 20 } else { DEFAULT_LIMIT }),
            strict: self.strict,
            timeout_ms: self.seconds * 1000,
        }
    }
}
