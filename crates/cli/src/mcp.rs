//! Model Context Protocol transport over stdio.
//!
//! Every tool call is parsed with the CLI's own clap definition and run by the CLI's command
//! handlers, so results are identical to `rhumbly <command> --format jsonl`, or, with
//! `rhumbly mcp --format compact`, to `--format compact` preceded by the CLI's warnings.
use crate::{
    Cli, diagnostics,
    output::{Output, OutputFormat},
};
use clap::Parser;
use protocol::{Frame, Request, RpcError};
use rhumbly_daemon::{LspPool, LspRequestConfig};
use serde_json::{Map, Value, json};
use std::{
    io::{self, BufRead, Write},
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    time::Duration,
};

mod protocol;
mod tools;

#[cfg(test)]
mod tests;

const SUPPORTED_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_OUTPUT_BYTES: usize = 8 << 20;
const INSTRUCTIONS: &str = "Rhumbly returns source-grounded code facts for this repository. Use `search` for literals, paths and regex; `knowledge` for documents, contracts and config keys; `symbol` for a known identifier's definition; `refs`/`callers`/`callees` for call relationships (name-matched links are `candidate`, not verified); `context` for task-level discovery within a byte or token budget, then `expand` a handle for more. Run `index` after edits; results report `fresh|partial|stale`.";

#[derive(clap::Args, Clone, Copy, Default)]
pub(super) struct Options {
    /// Permit trusted semantic and diagnostics requests to start language servers.
    #[arg(long)]
    trust_lsp: bool,
    /// Permit the index tool to execute installed SCIP indexers and project build logic.
    #[arg(long)]
    trust_semantic_index: bool,
    /// Permit live tools to override the preset executable or arguments.
    #[arg(long)]
    allow_lsp_server_override: bool,
    /// Permit live tools to ground regular files outside the workspace read-only.
    #[arg(long)]
    allow_external_targets: bool,
    /// Set by `--format compact`: tool results carry the CLI compact text instead of JSON.
    #[arg(skip)]
    compact: bool,
}

impl Options {
    pub(super) fn with_compact(self, compact: bool) -> Self {
        Self { compact, ..self }
    }
}

pub(crate) struct Session {
    options: Options,
    pub(crate) pool: LspPool,
}

impl Session {
    pub(crate) fn trust_semantic_index(&self) -> bool {
        self.options.trust_semantic_index
    }

    pub(crate) fn lsp_config<'a>(&self, root: &'a Path, timeout: Duration) -> LspRequestConfig<'a> {
        LspRequestConfig {
            repo_root: root,
            request_timeout: timeout.min(Duration::from_secs(60)),
            trust_lsp: self.options.trust_lsp,
            allow_lsp_server_override: self.options.allow_lsp_server_override,
            allow_external_targets: self.options.allow_external_targets,
        }
    }
}

pub(super) fn serve_stdio(repo: PathBuf, options: Options) -> anyhow::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve(&repo, options, &mut stdin.lock(), &mut stdout.lock())?;
    Ok(())
}

/// Serves requests sequentially until the input ends.
fn serve(
    repo: &Path,
    options: Options,
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> io::Result<()> {
    let session = Session {
        options,
        pool: LspPool::new(),
    };
    let result = serve_loop(repo, &session, reader, writer);
    session.pool.shutdown_all();
    result
}

fn serve_loop(
    repo: &Path,
    session: &Session,
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        let response = match protocol::read_frame(reader, &mut line)? {
            Frame::Eof => return Ok(()),
            Frame::TooLong => Some(protocol::error_response(
                &Value::Null,
                protocol::PARSE_ERROR,
                "line exceeds the 1 MiB limit",
            )),
            Frame::Line if line.iter().all(u8::is_ascii_whitespace) => None,
            Frame::Line => handle_line(repo, session, &line),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut *writer, &response)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
    }
}

fn handle_line(repo: &Path, session: &Session, line: &[u8]) -> Option<Value> {
    let request = match protocol::parse(line) {
        Ok(request) => request,
        Err(response) => return Some(response),
    };
    let Request { id, method, params } = request;
    // Without an id the message is a notification: `notifications/*` need no action, and any
    // other method is ignored so a client cannot trigger a tool without being able to read it.
    let id = id?;
    Some(match dispatch(repo, session, &method, &params) {
        Ok(result) => protocol::result_response(&id, result),
        Err(error) => protocol::error_response(&id, error.code, &error.message),
    })
}

fn dispatch(
    repo: &Path,
    session: &Session,
    method: &str,
    params: &Value,
) -> Result<Value, RpcError> {
    match method {
        "initialize" => Ok(initialize(params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools::list()})),
        "tools/call" => call_tool(repo, session, params),
        _ => Err(RpcError::new(
            protocol::METHOD_NOT_FOUND,
            format!("method not found: {method}"),
        )),
    }
}

fn initialize(params: &Value) -> Value {
    let version = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .filter(|requested| SUPPORTED_VERSIONS.contains(requested))
        .unwrap_or(SUPPORTED_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "rhumbly", "version": env!("CARGO_PKG_VERSION")},
        "instructions": INSTRUCTIONS,
    })
}

fn call_tool(repo: &Path, session: &Session, params: &Value) -> Result<Value, RpcError> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params("missing tool name"))?;
    let tool = tools::find(name)
        .ok_or_else(|| RpcError::invalid_params(format!("unknown tool `{name}`")))?;
    let no_arguments = Map::new();
    let arguments = match params.get("arguments") {
        None => &no_arguments,
        Some(Value::Object(arguments)) => arguments,
        Some(_) => return Err(RpcError::invalid_params("arguments must be an object")),
    };
    let options = session.options;
    if name == "index"
        && arguments.get("semantic").and_then(Value::as_bool) == Some(true)
        && !options.trust_semantic_index
    {
        return Err(RpcError::invalid_params(
            "semantic indexing requires rhumbly mcp --trust-semantic-index",
        ));
    }
    if matches!(name, "semantic" | "diagnostics") {
        if !options.trust_lsp {
            return Ok(tool_result(
                "error: language server execution requires rhumbly mcp --trust-lsp",
                true,
            ));
        }
        if !options.allow_lsp_server_override
            && (arguments.contains_key("server") || arguments.contains_key("server_args"))
        {
            return Ok(tool_result(
                "error: server overrides require rhumbly mcp --allow-lsp-server-override",
                true,
            ));
        }
        if !options.allow_external_targets
            && arguments
                .get("allow_external_targets")
                .and_then(Value::as_bool)
                == Some(true)
        {
            return Ok(tool_result(
                "error: external targets require rhumbly mcp --allow-external-targets",
                true,
            ));
        }
    }
    let argv = tool.argv(repo, arguments)?;
    Ok(match guarded(|| run_command(argv, session)) {
        Ok(text) => tool_result(&text, false),
        Err(message) => tool_result(&message, true),
    })
}

fn tool_result(text: &str, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

fn guarded(run: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    panic::catch_unwind(AssertUnwindSafe(run))
        .unwrap_or_else(|_| Err("error: internal error".to_owned()))
}

/// Runs one parsed CLI invocation and returns its output, or the failure message.
fn run_command(argv: Vec<std::ffi::OsString>, session: &Session) -> Result<String, String> {
    let cli = Cli::try_parse_from(argv).map_err(|error| error.render().to_string())?;
    let buffer = CappedBuffer::new(MAX_OUTPUT_BYTES);
    let compact = session.options.compact;
    let mut output = if compact {
        Output::new(buffer, OutputFormat::Compact)
    } else {
        Output::new_compact_json(buffer)
    };
    let (outcome, warnings) =
        diagnostics::capture(|| crate::execute(cli, &mut output, Some(session)));
    let report = || {
        let text = String::from_utf8(output.into_writer().bytes)
            .map_err(|_| "error: command output was not valid UTF-8".to_owned())?;
        // JSON results stay a single document; their own fields carry these facts.
        Ok::<_, String>(match warnings.is_empty() || !compact {
            true => text,
            false => format!("{}\n{text}", warnings.join("\n")),
        })
    };
    match outcome {
        Ok(()) => report(),
        Err(error) if error.is::<crate::semantic::outcome::ReportedLspFailure>() => Err(report()?),
        Err(error) => Err(format!("error: {error:#}")),
    }
}

/// In-memory writer that refuses to grow past its cap.
struct CappedBuffer {
    bytes: Vec<u8>,
    cap: usize,
}

impl CappedBuffer {
    fn new(cap: usize) -> Self {
        Self {
            bytes: Vec::new(),
            cap,
        }
    }
}

impl Write for CappedBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.bytes.len() + data.len() > self.cap {
            return Err(io::Error::other("output exceeds the 8 MiB limit"));
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
