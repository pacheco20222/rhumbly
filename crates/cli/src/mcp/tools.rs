//! The MCP tool table, its JSON Schemas and the mapping from tool arguments to CLI argv.
//!
//! Descriptions and enum values are read from the clap definition so they cannot drift from the CLI;
//! [`brief`] shortens the wordiest descriptions.
use super::protocol::RpcError;
use crate::Cli;
use arg::Arg;
use clap::{Command, CommandFactory};
use serde_json::{Map, Value, json};
use std::{ffi::OsString, path::Path};

mod arg;
mod brief;
mod catalog;
mod live;

#[cfg(test)]
mod tests;

use catalog::TOOLS;

pub(super) struct Tool {
    pub(super) name: &'static str,
    positionals: &'static [Arg],
    flags: &'static [Arg],
    required_flags: &'static [&'static str],
}

pub(super) fn find(name: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|tool| tool.name == name)
}

pub(super) fn list() -> Value {
    let cli = Cli::command();
    Value::Array(TOOLS.iter().map(|tool| tool.describe(&cli)).collect())
}

impl Tool {
    fn arguments(&self) -> impl Iterator<Item = &Arg> {
        self.positionals.iter().chain(self.flags)
    }

    /// MCP advertises one annotation set for all calls, including trusted semantic index runs.
    fn annotations(&self) -> Value {
        if self.name == "index" {
            json!({"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true})
        } else if matches!(self.name, "semantic" | "diagnostics" | "traces_ingest") {
            json!({"readOnlyHint": false})
        } else {
            json!({"readOnlyHint": true})
        }
    }

    fn describe(&self, cli: &Command) -> Value {
        let command = command_definition(cli, self.name);
        let about = brief::tool(self.name).map_or_else(
            || {
                command
                    .and_then(Command::get_about)
                    .map(ToString::to_string)
                    .unwrap_or_default()
            },
            str::to_owned,
        );
        let mut properties = Map::new();
        for argument in self.arguments() {
            let mut schema = argument.schema(command);
            if let Some(text) = brief::argument(self.name, argument.name) {
                schema["description"] = json!(text);
            }
            if self.name == "status" && argument.name == "paths" {
                schema["minItems"] = json!(1);
                schema["maxItems"] = json!(rhumbly_index::MAX_STATUS_PATHS);
            }
            properties.insert(argument.name.to_owned(), schema);
        }
        let mut required: Vec<&str> = self
            .positionals
            .iter()
            .filter(|argument| {
                !argument.optional
                    && !matches!(argument.kind, arg::Kind::OptionalText)
                    && argument
                        .clap_argument(command)
                        .is_some_and(clap::Arg::is_required_set)
            })
            .map(|argument| argument.name)
            .collect();
        required.extend(self.required_flags);
        json!({
            "name": self.name,
            "description": about,
            "inputSchema": {
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false,
            },
            "annotations": self.annotations(),
        })
    }

    fn reject_unknown(&self, arguments: &Map<String, Value>) -> Result<(), RpcError> {
        let known = |key: &String| {
            self.arguments()
                .any(|argument| argument.name == key.as_str())
        };
        match arguments.keys().find(|key| !known(key)) {
            Some(unknown) => Err(RpcError::invalid_params(format!(
                "unknown argument `{unknown}` for tool `{}`",
                self.name
            ))),
            None => Ok(()),
        }
    }

    /// Builds the argv for one invocation. Every client value becomes exactly one element: flag
    /// values use `--name=value` and the positionals follow `--`, so none can be read as a flag.
    pub(super) fn argv(
        &self,
        repo: &Path,
        arguments: &Map<String, Value>,
    ) -> Result<Vec<OsString>, RpcError> {
        self.reject_unknown(arguments)?;
        let mut repo_flag = OsString::from("--repo=");
        repo_flag.push(repo);
        let mut argv: Vec<OsString> = vec![
            "rhumbly".into(),
            "--format".into(),
            "json".into(),
            repo_flag,
        ];
        argv.extend(command_path(self.name).iter().map(OsString::from));
        if self.name == "status_git" {
            argv.push("--git".into());
        }
        for argument in self.flags {
            if let Some(value) = arguments.get(argument.name) {
                if self.name == "status"
                    && argument.name == "paths"
                    && let Some(items) = value.as_array()
                    && (items.is_empty() || items.len() > rhumbly_index::MAX_STATUS_PATHS)
                {
                    return Err(RpcError::invalid_params(format!(
                        "argument `paths` must contain 1 to {} paths",
                        rhumbly_index::MAX_STATUS_PATHS
                    )));
                }
                argument.push_flag(repo, value, &mut argv)?;
            }
        }
        let cli = Cli::command();
        let subcommand = command_definition(&cli, self.name);
        let mut pushed_sep = false;
        for argument in self.positionals {
            let optional = argument.optional
                || matches!(argument.kind, arg::Kind::OptionalText)
                || !argument
                    .clap_argument(subcommand)
                    .is_some_and(clap::Arg::is_required_set);
            if optional && !arguments.contains_key(argument.name) {
                continue;
            }
            if !pushed_sep {
                argv.push("--".into());
                pushed_sep = true;
            }
            let value = argument.required_text(arguments)?;
            if matches!(argument.kind, arg::Kind::RepoFile) {
                argv.push(
                    arg::repo_file(repo, value)
                        .ok_or_else(|| {
                            RpcError::invalid_params(format!(
                                "argument `{}` must be an existing repository-relative file path",
                                argument.name
                            ))
                        })?
                        .into_os_string(),
                );
            } else {
                argv.push(value.into());
            }
        }
        Ok(argv)
    }
}

fn command_path(name: &'static str) -> Vec<&'static str> {
    match name {
        "status_git" => vec!["status"],
        "traces_ingest" => vec!["traces", "ingest"],
        "traces_list" => vec!["traces", "list"],
        _ => vec![name],
    }
}

fn command_definition<'a>(cli: &'a Command, name: &'static str) -> Option<&'a Command> {
    let mut command: Option<&Command> = None;
    for segment in command_path(name) {
        command = match command {
            Some(parent) => parent.find_subcommand(segment),
            None => cli.find_subcommand(segment),
        };
        if command.is_none() {
            break;
        }
    }
    command
}
