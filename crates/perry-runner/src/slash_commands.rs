//! The slash commands of pi (design-v4 section 7.1).
//!
//! [`query`] starts a short, separate pi process (see [`crate::short_pi`]) and sends
//! `get_commands`. The answer depends on the layers and on the project, so the daemon caches
//! it for each `cwd` and drops the cache when a layer changes.

use std::path::Path;

use perry_protocol::{CommandSource, SlashCommand};
use serde_json::{Value, json};

use crate::backend::AgentSession;
use crate::error::{Error, Result};
use crate::short_pi::{TtlCache, data_of, with_session};

/// A cache of command lists for each `cwd`.
pub type CommandCache = TtlCache<Vec<SlashCommand>>;

/// Ask a short pi process for its slash commands.
pub async fn query(
    pi_bin: &Path,
    agent_dir: &Path,
    cwd: &Path,
    extension: Option<&Path>,
    env: &std::collections::BTreeMap<String, String>,
) -> Result<Vec<SlashCommand>> {
    with_session(pi_bin, agent_dir, cwd, extension, env, async |session| {
        let response = session.send(json!({"type": "get_commands"})).await?;
        parse(&data_of(&response, "get_commands")?)
    })
    .await
}

/// The commands of a cache, or a new query.
pub async fn cached(
    cache: &CommandCache,
    pi_bin: &Path,
    agent_dir: &Path,
    cwd: &Path,
    extension: Option<&Path>,
    env: &std::collections::BTreeMap<String, String>,
) -> Result<Vec<SlashCommand>> {
    cache
        .get_or_query(cwd, async || {
            query(pi_bin, agent_dir, cwd, extension, env).await
        })
        .await
}

/// Read the `data` of a `get_commands` response. An entry without a name or with an unknown
/// source is skipped.
fn parse(data: &Value) -> Result<Vec<SlashCommand>> {
    let raw = data
        .get("commands")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::InvalidCommand("pi gave no `commands` list".to_owned()))?;
    Ok(raw.iter().filter_map(command_of).collect())
}

fn command_of(raw: &Value) -> Option<SlashCommand> {
    let name = raw.get("name").and_then(Value::as_str)?;
    let builtin = raw
        .pointer("/sourceInfo/path")
        .and_then(Value::as_str)
        .is_some_and(|p| p.starts_with("builtin:"));
    let source = match raw.get("source").and_then(Value::as_str)? {
        _ if builtin => CommandSource::Builtin,
        "extension" => CommandSource::Extension,
        "prompt" => CommandSource::Prompt,
        "skill" => CommandSource::Skill,
        _ => return None,
    };
    Some(SlashCommand {
        name: name.to_owned(),
        description: raw
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_maps_sources_and_skips_bad_entries() {
        let data = json!({"commands": [
            {"name": "review", "description": "Review", "source": "prompt",
             "sourceInfo": {"path": "/ws/.agent/prompts/review.md"}},
            {"name": "skill:x", "source": "skill"},
            {"name": "mcp", "source": "extension", "sourceInfo": {"path": "builtin:mcp"}},
            {"name": "ext", "source": "extension"},
            {"name": "odd", "source": "other"},
            {"source": "prompt"}
        ]});
        let commands = parse(&data).unwrap();
        let view: Vec<_> = commands
            .iter()
            .map(|c| (c.name.as_str(), c.source, c.description.as_deref()))
            .collect();
        assert_eq!(
            view,
            [
                ("review", CommandSource::Prompt, Some("Review")),
                ("skill:x", CommandSource::Skill, None),
                ("mcp", CommandSource::Builtin, None),
                ("ext", CommandSource::Extension, None),
            ]
        );
    }

    #[test]
    fn parse_needs_the_list() {
        assert!(parse(&json!({})).is_err());
    }
}
