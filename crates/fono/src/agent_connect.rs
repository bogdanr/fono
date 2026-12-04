// SPDX-License-Identifier: GPL-3.0-only
//! Adds Fono's MCP server to a coding agent's own config file.
//!
//! Each agent keeps its MCP servers in a different file and shape, named by
//! the `mcp_format` field of its `agents.toml` entry:
//!
//! | `mcp_format`       | Shape                                              |
//! | ------------------ | -------------------------------------------------- |
//! | `json-mcp-servers` | JSON `mcpServers.fono = {command, args}`           |
//! | `crush-json`       | JSON `mcp.fono = {type: "stdio", command, args}`   |
//! | `opencode-json`    | JSON `mcp.fono = {type: "local", command: [..]}`   |
//! | `codex-toml`       | TOML `[mcp_servers.fono]`                          |
//! | `goose-yaml`       | YAML `extensions.fono` (edited as text)            |
//!
//! Every writer touches only the `fono` entry. An entry the user wrote by
//! hand is left alone; the one exception is the plain `fono mcp serve` entry
//! that earlier versions wrote, which gains the `--agent <name>` argument so
//! the server knows which agent it is talking to.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::agents::AgentEntry;

/// What [`ensure`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The entry was added or updated (or would be, in a dry run).
    Changed,
    /// The entry Fono would write is already there; nothing was written.
    AlreadyOk,
    /// A `fono` entry the user wrote by hand is there and was not touched.
    /// It starts the server without `--agent`, so that agent is not
    /// governed by a per-agent voice setting.
    LeftAlone,
    /// The file was left untouched, for the stated reason.
    Skipped(String),
}

/// The command line an agent runs to start Fono's MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub command: String,
    pub args: Vec<String>,
}

impl Launch {
    /// `fono mcp serve --agent <name>`, with `fono` spelled the way the
    /// agent will be able to find it (see [`fono_command`]).
    pub fn for_agent(name: &str) -> Self {
        Self::new(fono_command(), name)
    }

    pub fn new(command: impl Into<String>, agent: &str) -> Self {
        Self {
            command: command.into(),
            args: ["mcp", "serve", "--agent", agent].map(String::from).to_vec(),
        }
    }

    /// Command and arguments as one list, for formats that store them so.
    fn argv(&self) -> Vec<String> {
        std::iter::once(self.command.clone()).chain(self.args.iter().cloned()).collect()
    }
}

/// `fono` when `$PATH` resolves that name to the running binary, otherwise
/// the running binary's absolute path. An agent started from a desktop
/// launcher may not share the shell's `$PATH`, and a bare name that resolves
/// to a different build would start the wrong server.
pub fn fono_command() -> String {
    match crate::agent_setup::preflight_fono_on_path() {
        None => "fono".to_string(),
        Some(_) => std::env::current_exe()
            .ok()
            .and_then(|p| p.to_str().map(str::to_string))
            .unwrap_or_else(|| "fono".to_string()),
    }
}

/// True for the entry older versions wrote: `fono mcp serve`, no more.
fn is_plain(command: &str, args: &[String]) -> bool {
    Path::new(command).file_stem().and_then(|s| s.to_str()) == Some("fono")
        && args == ["mcp", "serve"]
}

fn home_dir() -> PathBuf {
    PathBuf::from(
        std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default(),
    )
}

/// Resolve a config path from `agents.toml`.
///
/// Supports a leading `~` and a leading `${VAR:-default}`, where the default
/// may itself start with `~`: `${CODEX_HOME:-~/.codex}/config.toml`.
pub fn resolve_config_path(spec: &str) -> PathBuf {
    resolve_config_path_with(spec, |k| std::env::var(k).ok().filter(|v| !v.is_empty()))
}

fn resolve_config_path_with(spec: &str, env: impl Fn(&str) -> Option<String>) -> PathBuf {
    let tilde = |p: &str| match p.strip_prefix('~') {
        Some("") => home_dir(),
        Some(rest) if rest.starts_with('/') => home_dir().join(&rest[1..]),
        _ => PathBuf::from(p),
    };
    if let Some((var, rest)) = spec.strip_prefix("${").and_then(|s| s.split_once('}')) {
        let (name, default) = var.split_once(":-").unwrap_or((var, ""));
        let base = env(name).map_or_else(|| tilde(default), PathBuf::from);
        return base.join(rest.trim_start_matches('/'));
    }
    tilde(spec)
}

/// Whether the agent that owns `config_path` appears to be installed: the
/// file exists, or its directory does. A file that sits directly in the home
/// directory (`~/.claude.json`) must itself exist.
///
/// `$PATH` is deliberately not consulted: a daemon started at login often has
/// a shorter `$PATH` than the user's shell.
pub fn looks_installed(config_path: &Path) -> bool {
    config_path.exists()
        || config_path.parent().is_some_and(|dir| dir.is_dir() && dir != home_dir().as_path())
}

/// Make sure `entry`'s config file starts Fono's MCP server with `launch`.
pub fn ensure(entry: &AgentEntry, launch: &Launch, dry_run: bool) -> Result<Outcome> {
    let path = resolve_config_path(&entry.mcp_config_path);
    ensure_at(&entry.mcp_format, &path, launch, dry_run)
}

/// [`ensure`] with the format and file given directly.
pub fn ensure_at(format: &str, path: &Path, launch: &Launch, dry_run: bool) -> Result<Outcome> {
    let edit = match format {
        "" | "json-mcp-servers" => edit_json(path, launch, JsonShape::McpServers)?,
        "crush-json" => edit_json(path, launch, JsonShape::Crush)?,
        "opencode-json" => edit_json(path, launch, JsonShape::Opencode)?,
        "codex-toml" => edit_codex_toml(path, launch)?,
        "goose-yaml" => edit_goose_yaml(path, launch)?,
        other => Edit::Done(Outcome::Skipped(format!("unknown mcp_format `{other}`"))),
    };
    match edit {
        Edit::Done(outcome) => Ok(outcome),
        Edit::Write(contents) => {
            if !dry_run {
                write_atomic(path, &contents)?;
            }
            Ok(Outcome::Changed)
        }
    }
}

/// Add Fono to every installed agent it has not been added to before, and
/// return the display names of the agents whose config was changed.
///
/// An agent is added once: after that it has a `[mcp.agents.<name>]` row
/// in Fono's config and its MCP config is never touched again, so a user who
/// removes Fono from an agent's config does not see it come back. An agent
/// whose config could not be edited gets no row and is retried at the next
/// start. While Fono is still in an agent's config, its tool permission rule
/// is checked on every start (see [`sync_tool_rules`]).
pub fn connect_new_agents(paths: &fono_core::Paths) -> Result<Vec<String>> {
    connect_agents(&crate::agents::load_all(paths)?, &paths.config_file(), &fono_command())
}

fn connect_agents(
    entries: &[AgentEntry],
    config_file: &Path,
    command: &str,
) -> Result<Vec<String>> {
    let cfg = fono_core::Config::load(config_file)?;
    if !cfg.mcp.enabled {
        return Ok(Vec::new());
    }
    let (mut rows, mut changed) = (Vec::new(), Vec::new());
    for entry in entries {
        if entry.mcp_config_path.is_empty() {
            continue;
        }
        let path = resolve_config_path(&entry.mcp_config_path);
        if let Some(row) = cfg.mcp.agents.get(&entry.name) {
            let launch = Launch::new(command, &entry.name);
            if let Ok(Outcome::AlreadyOk | Outcome::LeftAlone) =
                ensure_at(&entry.mcp_format, &path, &launch, true)
            {
                sync_tool_rules(entry, row.ask_first);
            }
            continue;
        }
        if !looks_installed(&path) {
            continue;
        }
        match ensure_at(&entry.mcp_format, &path, &Launch::new(command, &entry.name), false) {
            Ok(outcome @ (Outcome::Changed | Outcome::AlreadyOk)) => {
                sync_tool_rules(entry, false);
                if matches!(outcome, Outcome::Changed) {
                    changed.push(entry.label().to_string());
                }
                rows.push(entry.name.clone());
            }
            Ok(Outcome::LeftAlone) => {
                tracing::debug!(agent = %entry.name, "hand-written fono entry; left alone");
            }
            Ok(Outcome::Skipped(why)) => {
                tracing::info!(agent = %entry.name, "could not add Fono to this agent: {why}");
            }
            Err(e) => {
                tracing::warn!(agent = %entry.name, "adding Fono to this agent failed: {e:#}");
            }
        }
    }
    if !rows.is_empty() {
        // Load again right before saving, to keep a change made meanwhile.
        let mut cfg = fono_core::Config::load(config_file)?;
        for name in rows {
            cfg.mcp.agents.entry(name).or_default();
        }
        cfg.save(config_file).with_context(|| format!("saving {}", config_file.display()))?;
    }
    Ok(changed)
}

/// Bring the agent's tool permission rules in line with `ask_first`: when
/// off, Fono's allow rules are added to the agent's settings file (again, if
/// something removed them); when on, they are taken out, so the agent asks
/// before each Fono tool call. Agents without such a file are skipped. A
/// failure only costs the user the agent's own permission prompt, so it is
/// logged and retried at the next daemon start.
pub fn sync_tool_rules(entry: &AgentEntry, ask_first: bool) {
    if entry.permissions_path.is_empty() || entry.permissions_allow.is_empty() {
        return;
    }
    let path = resolve_config_path(&entry.permissions_path);
    let rules = &entry.permissions_allow;
    let result = if ask_first {
        crate::agent_setup::remove_allowed_tools(&path, rules)
    } else {
        crate::agent_setup::step_allow_tools(&path, rules, false)
    };
    match result {
        Ok(crate::agent_setup::StepResult::Written) => {
            tracing::info!(agent = %entry.name, ask_first, "updated Fono tool permissions");
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(agent = %entry.name, "updating Fono tool permissions: {e:#}"),
    }
}

/// [`sync_tool_rules`] for one agent by name, with `ask_first` read from
/// Fono's config.
pub fn sync_tool_rules_for(paths: &fono_core::Paths, agent: &str, cfg: &fono_core::Config) {
    let Ok(entries) = crate::agents::load_all(paths) else { return };
    if let Some(entry) = entries.iter().find(|e| e.name == agent) {
        sync_tool_rules(entry, cfg.mcp.agents.get(agent).is_some_and(|a| a.ask_first));
    }
}

/// Result of computing an edit, before anything touches the disk.
enum Edit {
    Done(Outcome),
    Write(String),
}

fn skipped(reason: impl Into<String>) -> Edit {
    Edit::Done(Outcome::Skipped(reason.into()))
}

fn read_if_exists(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Replace `path` with `contents` through a temporary file in the same
/// directory, so a crash never leaves the agent with half a config. A
/// symlinked config is written through to its target, and an existing file
/// keeps its permissions.
pub(crate) fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    use std::io::Write;
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir =
        target.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)
        .with_context(|| format!("creating a temporary file in {}", dir.display()))?;
    tmp.write_all(contents.as_bytes())?;
    if let Ok(meta) = std::fs::metadata(&target) {
        std::fs::set_permissions(tmp.path(), meta.permissions()).ok();
    }
    tmp.persist(&target).with_context(|| format!("writing {}", target.display()))?;
    Ok(())
}

// ─── JSON ─────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
enum JsonShape {
    McpServers,
    Crush,
    Opencode,
}

impl JsonShape {
    fn servers_key(self) -> &'static str {
        match self {
            Self::McpServers => "mcpServers",
            Self::Crush | Self::Opencode => "mcp",
        }
    }

    fn fresh(self, launch: &Launch) -> Value {
        match self {
            Self::McpServers => json!({ "command": launch.command, "args": launch.args }),
            Self::Crush => {
                json!({ "type": "stdio", "command": launch.command, "args": launch.args })
            }
            Self::Opencode => json!({ "type": "local", "command": launch.argv(), "enabled": true }),
        }
    }

    /// The command line an existing entry holds, if it has the usual shape.
    fn read(self, entry: &Value) -> Option<(String, Vec<String>)> {
        let strings = |v: &Value| -> Option<Vec<String>> {
            v.as_array()?.iter().map(|s| s.as_str().map(str::to_string)).collect()
        };
        match self {
            Self::McpServers | Self::Crush => Some((
                entry.get("command")?.as_str()?.to_string(),
                entry.get("args").map_or_else(|| Some(Vec::new()), strings)?,
            )),
            Self::Opencode => {
                let mut argv = strings(entry.get("command")?)?;
                if argv.is_empty() {
                    return None;
                }
                Some((argv.remove(0), argv))
            }
        }
    }

    /// Point an existing entry at `launch`, keeping its other keys.
    fn update(self, entry: &mut Value, launch: &Launch) {
        match self {
            Self::McpServers | Self::Crush => {
                entry["command"] = json!(launch.command);
                entry["args"] = json!(launch.args);
            }
            Self::Opencode => entry["command"] = json!(launch.argv()),
        }
    }
}

fn edit_json(path: &Path, launch: &Launch, shape: JsonShape) -> Result<Edit> {
    // JSON with comments cannot be rewritten without losing the comments.
    if path.extension().is_some_and(|e| e == "jsonc") || path.with_extension("jsonc").exists() {
        return Ok(skipped("the config is a .jsonc file; add the `fono` entry by hand"));
    }
    let raw = read_if_exists(path)?.unwrap_or_default();
    let mut root: Value = if raw.trim().is_empty() {
        json!({})
    } else {
        match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => return Ok(skipped(format!("{} is not plain JSON ({e})", path.display()))),
        }
    };
    let key = shape.servers_key();
    let Some(servers) = root
        .as_object_mut()
        .map(|o| o.entry(key).or_insert_with(|| json!({})))
        .and_then(Value::as_object_mut)
    else {
        return Ok(skipped(format!("`{key}` in {} is not an object", path.display())));
    };
    match servers.get_mut("fono") {
        None => {
            servers.insert("fono".to_string(), shape.fresh(launch));
        }
        Some(existing) => match shape.read(existing) {
            Some((command, args)) if is_plain(&command, &args) => shape.update(existing, launch),
            Some((_, args)) if args == launch.args => return Ok(Edit::Done(Outcome::AlreadyOk)),
            _ => return Ok(Edit::Done(Outcome::LeftAlone)),
        },
    }
    Ok(Edit::Write(serde_json::to_string_pretty(&root)? + "\n"))
}

// ─── Codex TOML ───────────────────────────────────────────────────────────────

/// `fono.listen` and `fono.confirm` block while the user speaks, so Codex's
/// default tool timeout is too short.
const TOOL_TIMEOUT_SECS: i64 = 300;

fn edit_codex_toml(path: &Path, launch: &Launch) -> Result<Edit> {
    use toml_edit::{value, Array, Document, Item, Table};

    let raw = read_if_exists(path)?.unwrap_or_default();
    let mut doc: Document = match raw.parse() {
        Ok(d) => d,
        Err(e) => return Ok(skipped(format!("{} is not valid TOML ({e})", path.display()))),
    };
    let args = || value(launch.args.iter().map(String::as_str).collect::<Array>());

    let servers = doc.entry("mcp_servers").or_insert_with(|| {
        // Implicit: renders as `[mcp_servers.fono]` with no bare
        // `[mcp_servers]` header above it.
        let mut t = Table::new();
        t.set_implicit(true);
        Item::Table(t)
    });
    let Some(servers) = servers.as_table_like_mut() else {
        return Ok(skipped(format!("`mcp_servers` in {} is not a table", path.display())));
    };
    if servers.contains_key("fono") {
        let Some(existing) = servers.get_mut("fono").and_then(Item::as_table_like_mut) else {
            return Ok(Edit::Done(Outcome::LeftAlone));
        };
        let command = existing.get("command").and_then(Item::as_str).unwrap_or_default();
        let current: Vec<String> = existing
            .get("args")
            .and_then(Item::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        if current == launch.args {
            return Ok(Edit::Done(Outcome::AlreadyOk));
        }
        if !is_plain(command, &current) {
            return Ok(Edit::Done(Outcome::LeftAlone));
        }
        existing.insert("command", value(launch.command.as_str()));
        existing.insert("args", args());
    } else {
        let mut t = Table::new();
        t["command"] = value(launch.command.as_str());
        t["args"] = args();
        t["tool_timeout_sec"] = value(TOOL_TIMEOUT_SECS);
        servers.insert("fono", Item::Table(t));
    }
    Ok(Edit::Write(doc.to_string()))
}

// ─── Goose YAML ───────────────────────────────────────────────────────────────

/// Quote a YAML scalar unless it is plainly safe bare.
fn yaml_scalar(s: &str) -> String {
    let bare = !s.is_empty()
        && !s.starts_with('-')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || "_./".contains(c) || c == '-');
    if bare {
        s.to_string()
    } else {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

fn yaml_unquote(s: &str) -> String {
    let s = s.trim();
    let quoted = s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')));
    if quoted {
        s[1..s.len() - 1].replace("\\\"", "\"").replace("\\\\", "\\")
    } else {
        s.to_string()
    }
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Goose's config is YAML, and no YAML parser is linked into the binary, so
/// the `extensions.fono` block is edited as text. Only the block layout Goose
/// itself writes is understood; anything else is left alone.
fn edit_goose_yaml(path: &Path, launch: &Launch) -> Result<Edit> {
    let Some(raw) = read_if_exists(path)? else {
        return Ok(skipped(format!("{} does not exist yet", path.display())));
    };
    let mut lines: Vec<String> = raw.split('\n').map(str::to_string).collect();
    let Some(start) = lines.iter().position(|l| l.trim_end() == "extensions:") else {
        return Ok(skipped(format!("no `extensions:` section in {}", path.display())));
    };
    let is_content = |l: &str| !l.trim().is_empty() && !l.trim_start().starts_with('#');
    // The section runs until the next top-level key.
    let end = (start + 1..lines.len())
        .find(|&i| is_content(&lines[i]) && indent_of(&lines[i]) == 0)
        .unwrap_or(lines.len());
    let child_indent =
        (start + 1..end).find(|&i| is_content(&lines[i])).map_or(2, |i| indent_of(&lines[i]));
    let pad = " ".repeat(child_indent);

    let existing = (start + 1..end)
        .find(|&i| indent_of(&lines[i]) == child_indent && lines[i].trim() == "fono:");
    let Some(head) = existing else {
        // Insert after the last line of the section that has content.
        let at =
            (start + 1..end).rev().find(|&i| is_content(&lines[i])).map_or(start + 1, |i| i + 1);
        let mut block = vec![
            format!("{pad}fono:"),
            format!("{pad}  enabled: true"),
            format!("{pad}  type: stdio"),
            format!("{pad}  name: fono"),
            format!(
                "{pad}  description: Voice tools from Fono (speak, listen, confirm, summarize)"
            ),
            format!("{pad}  cmd: {}", yaml_scalar(&launch.command)),
            format!("{pad}  args:"),
        ];
        block.extend(launch.args.iter().map(|a| format!("{pad}  - {}", yaml_scalar(a))));
        block.extend([
            format!("{pad}  envs: {{}}"),
            format!("{pad}  env_keys: []"),
            format!("{pad}  timeout: {TOOL_TIMEOUT_SECS}"),
            format!("{pad}  bundled: null"),
            format!("{pad}  available_tools: []"),
        ]);
        lines.splice(at..at, block);
        return Ok(Edit::Write(lines.join("\n")));
    };

    // An entry exists. Rewrite it only if it is the plain one.
    let block_end = (head + 1..end)
        .find(|&i| is_content(&lines[i]) && indent_of(&lines[i]) <= child_indent)
        .unwrap_or(end);
    let field = |name: &str| {
        (head + 1..block_end).find(|&i| lines[i].trim_start().starts_with(&format!("{name}:")))
    };
    let (Some(cmd_at), Some(args_at)) = (field("cmd"), field("args")) else {
        return Ok(Edit::Done(Outcome::LeftAlone));
    };
    // `args:` must be followed by a block list; a flow list (`args: [a, b]`)
    // is not something Goose writes, so it marks a hand-edited entry.
    if lines[args_at].trim() != "args:" {
        return Ok(Edit::Done(Outcome::LeftAlone));
    }
    let items_end = (args_at + 1..block_end)
        .find(|&i| !lines[i].trim_start().starts_with("- "))
        .unwrap_or(block_end);
    let items: Vec<String> =
        lines[args_at + 1..items_end].iter().map(|l| yaml_unquote(&l.trim_start()[2..])).collect();
    let command = yaml_unquote(lines[cmd_at].trim_start().trim_start_matches("cmd:"));
    if items == launch.args {
        return Ok(Edit::Done(Outcome::AlreadyOk));
    }
    if !is_plain(&command, &items) {
        return Ok(Edit::Done(Outcome::LeftAlone));
    }
    let item_pad = " ".repeat(indent_of(&lines[args_at + 1]));
    let field_pad = " ".repeat(indent_of(&lines[cmd_at]));
    lines[cmd_at] = format!("{field_pad}cmd: {}", yaml_scalar(&launch.command));
    lines.splice(
        args_at + 1..items_end,
        launch.args.iter().map(|a| format!("{item_pad}- {}", yaml_scalar(a))),
    );
    Ok(Edit::Write(lines.join("\n")))
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn launch() -> Launch {
        Launch::new("fono", "test-agent")
    }

    fn run(format: &str, file: &str, before: Option<&str>) -> (Outcome, Option<String>) {
        let dir = TempDir::new().unwrap();
        let p = dir.path().join(file);
        if let Some(b) = before {
            fs::write(&p, b).unwrap();
        }
        let out = ensure_at(format, &p, &launch(), false).unwrap();
        (out, fs::read_to_string(&p).ok())
    }

    fn json_of(s: Option<&String>) -> Value {
        serde_json::from_str(s.unwrap()).unwrap()
    }

    const WANT_ARGS: [&str; 4] = ["mcp", "serve", "--agent", "test-agent"];

    // ── JSON ──────────────────────────────────────────────────────────────────

    #[test]
    fn json_creates_file_and_is_idempotent() {
        let dir = TempDir::new().unwrap();
        let p = dir.path().join("sub").join("mcp.json");
        assert_eq!(ensure_at("", &p, &launch(), false).unwrap(), Outcome::Changed);
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["fono"], json!({"command": "fono", "args": WANT_ARGS}));
        assert_eq!(ensure_at("", &p, &launch(), false).unwrap(), Outcome::AlreadyOk);
    }

    #[test]
    fn json_dry_run_writes_nothing() {
        let dir = TempDir::new().unwrap();
        let p = dir.path().join("mcp.json");
        assert_eq!(ensure_at("", &p, &launch(), true).unwrap(), Outcome::Changed);
        assert!(!p.exists());
    }

    #[test]
    fn json_keeps_other_servers_and_upgrades_the_plain_entry() {
        let before = r#"{"theme":"dark","mcpServers":{"other":{"command":"o","args":[]},
            "fono":{"type":"stdio","command":"fono","args":["mcp","serve"],"env":{}}}}"#;
        let (out, after) = run("json-mcp-servers", "c.json", Some(before));
        assert_eq!(out, Outcome::Changed);
        let v = json_of(after.as_ref());
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["mcpServers"]["other"]["command"], "o");
        assert_eq!(v["mcpServers"]["fono"]["args"], json!(WANT_ARGS));
        assert_eq!(v["mcpServers"]["fono"]["type"], "stdio");
        assert_eq!(v["mcpServers"]["fono"]["env"], json!({}));
    }

    #[test]
    fn json_leaves_a_hand_written_entry_alone() {
        let before =
            r#"{"mcpServers":{"fono":{"command":"/opt/fono","args":["mcp","serve","-v"]}}}"#;
        let (out, after) = run("", "c.json", Some(before));
        assert_eq!(out, Outcome::LeftAlone);
        assert_eq!(after.as_deref(), Some(before));
    }

    #[test]
    fn json_skips_what_it_cannot_rewrite_safely() {
        let broken = "{ // comment\n \"mcp\": {} }";
        let (out, after) = run("crush-json", "c.json", Some(broken));
        assert!(matches!(out, Outcome::Skipped(_)));
        assert_eq!(after.as_deref(), Some(broken));

        let (out, _) = run("opencode-json", "opencode.jsonc", Some("{}"));
        assert!(matches!(out, Outcome::Skipped(_)));

        let (out, _) = run("", "c.json", Some(r#"{"mcpServers":[]}"#));
        assert!(matches!(out, Outcome::Skipped(_)));
    }

    #[test]
    fn opencode_and_crush_shapes() {
        let (_, after) = run("opencode-json", "opencode.json", Some("{}"));
        let mut argv = vec!["fono"];
        argv.extend(WANT_ARGS);
        assert_eq!(
            json_of(after.as_ref())["mcp"]["fono"],
            json!({"type": "local", "command": argv, "enabled": true})
        );

        let before =
            r#"{"mcp":{"fono":{"type":"local","command":["fono","mcp","serve"],"enabled":false}}}"#;
        let (out, after) = run("opencode-json", "opencode.json", Some(before));
        assert_eq!(out, Outcome::Changed);
        assert_eq!(json_of(after.as_ref())["mcp"]["fono"]["command"], json!(argv));
        assert_eq!(json_of(after.as_ref())["mcp"]["fono"]["enabled"], false);

        let (_, after) = run("crush-json", "crush.json", None);
        assert_eq!(
            json_of(after.as_ref())["mcp"]["fono"],
            json!({"type": "stdio", "command": "fono", "args": WANT_ARGS})
        );
    }

    // ── Codex TOML ────────────────────────────────────────────────────────────

    #[test]
    fn codex_adds_table_and_keeps_comments() {
        let before =
            "# my settings\nmodel = \"gpt-5\"  # fast\n\n[mcp_servers.other]\ncommand = \"o\"\n";
        let (out, after) = run("codex-toml", "config.toml", Some(before));
        assert_eq!(out, Outcome::Changed);
        let after = after.unwrap();
        assert!(after.starts_with(before), "existing text must be kept verbatim:\n{after}");
        assert!(after.contains("[mcp_servers.fono]"));
        let v: toml::Value = toml::from_str(&after).unwrap();
        let fono = &v["mcp_servers"]["fono"];
        assert_eq!(fono["command"].as_str(), Some("fono"));
        assert_eq!(fono["args"].as_array().unwrap().len(), 4);
        assert_eq!(fono["tool_timeout_sec"].as_integer(), Some(300));
    }

    #[test]
    fn codex_creates_file_without_bare_parent_header() {
        let (out, after) = run("codex-toml", "config.toml", None);
        assert_eq!(out, Outcome::Changed);
        let after = after.unwrap();
        assert!(after.contains("[mcp_servers.fono]"));
        assert!(!after.contains("[mcp_servers]\n"));
    }

    #[test]
    fn codex_upgrades_plain_entry_and_keeps_its_comment() {
        let before = "[mcp_servers.fono]\ncommand = \"fono\"\nargs = [\"mcp\", \"serve\"]\n# listen blocks while the user speaks\ntool_timeout_sec = 120\n";
        let (out, after) = run("codex-toml", "config.toml", Some(before));
        assert_eq!(out, Outcome::Changed);
        let after = after.unwrap();
        assert!(after.contains("# listen blocks while the user speaks"));
        assert!(after.contains("tool_timeout_sec = 120"));
        assert!(after.contains(r#"args = ["mcp", "serve", "--agent", "test-agent"]"#), "{after}");
        let dir = TempDir::new().unwrap();
        let p = dir.path().join("config.toml");
        fs::write(&p, &after).unwrap();
        assert_eq!(ensure_at("codex-toml", &p, &launch(), false).unwrap(), Outcome::AlreadyOk);
    }

    #[test]
    fn codex_skips_invalid_toml() {
        let (out, after) = run("codex-toml", "config.toml", Some("model = = 3"));
        assert!(matches!(out, Outcome::Skipped(_)));
        assert_eq!(after.as_deref(), Some("model = = 3"));
    }

    // ── Goose YAML ────────────────────────────────────────────────────────────

    const GOOSE: &str = "extensions:\n  developer:\n    enabled: true\n    type: builtin\n    args:\n    - x\nGOOSE_PROVIDER: openrouter\n";

    #[test]
    fn goose_inserts_block_inside_extensions() {
        let (out, after) = run("goose-yaml", "config.yaml", Some(GOOSE));
        assert_eq!(out, Outcome::Changed);
        let after = after.unwrap();
        let want = "    - x\n  fono:\n    enabled: true\n    type: stdio\n    name: fono\n";
        assert!(after.contains(want), "{after}");
        assert!(after.contains("    cmd: fono\n    args:\n    - mcp\n    - serve\n    - \"--agent\"\n    - test-agent\n"), "{after}");
        assert!(
            after.ends_with("    available_tools: []\nGOOSE_PROVIDER: openrouter\n"),
            "{after}"
        );
    }

    #[test]
    fn goose_upgrades_plain_entry_then_is_idempotent() {
        let before = "extensions:\n  fono:\n    enabled: true\n    cmd: fono\n    args:\n    - mcp\n    - serve\n    envs: {}\n    timeout: 300\nGOOSE_MODEL: m\n";
        let dir = TempDir::new().unwrap();
        let p = dir.path().join("config.yaml");
        fs::write(&p, before).unwrap();
        assert_eq!(ensure_at("goose-yaml", &p, &launch(), false).unwrap(), Outcome::Changed);
        let after = fs::read_to_string(&p).unwrap();
        assert_eq!(
            after,
            "extensions:\n  fono:\n    enabled: true\n    cmd: fono\n    args:\n    - mcp\n    - serve\n    - \"--agent\"\n    - test-agent\n    envs: {}\n    timeout: 300\nGOOSE_MODEL: m\n"
        );
        assert_eq!(ensure_at("goose-yaml", &p, &launch(), false).unwrap(), Outcome::AlreadyOk);
    }

    #[test]
    fn goose_skips_without_extensions_section_or_file() {
        let (out, after) = run("goose-yaml", "config.yaml", Some("GOOSE_MODEL: m\n"));
        assert!(matches!(out, Outcome::Skipped(_)));
        assert_eq!(after.as_deref(), Some("GOOSE_MODEL: m\n"));
        let (out, after) = run("goose-yaml", "config.yaml", None);
        assert!(matches!(out, Outcome::Skipped(_)));
        assert!(after.is_none());
    }

    // ── paths ─────────────────────────────────────────────────────────────────

    #[test]
    fn config_path_honours_env_override_and_default() {
        let home = home_dir();
        let unset = |_: &str| None;
        assert_eq!(
            resolve_config_path_with("${CODEX_HOME:-~/.codex}/config.toml", unset),
            home.join(".codex/config.toml")
        );
        assert_eq!(
            resolve_config_path_with("${CODEX_HOME:-~/.codex}/config.toml", |k| {
                (k == "CODEX_HOME").then(|| "/srv/codex".to_string())
            }),
            PathBuf::from("/srv/codex/config.toml")
        );
        assert_eq!(
            resolve_config_path_with("${CLAUDE_CONFIG_DIR:-~}/.claude.json", unset),
            home.join(".claude.json")
        );
        assert_eq!(
            resolve_config_path_with("~/.forge/.mcp.json", unset),
            home.join(".forge/.mcp.json")
        );
        assert_eq!(resolve_config_path_with("/abs/x.json", unset), PathBuf::from("/abs/x.json"));
    }

    #[test]
    fn installed_means_file_or_its_directory_exists() {
        let dir = TempDir::new().unwrap();
        assert!(looks_installed(&dir.path().join("config.toml")));
        assert!(!looks_installed(&dir.path().join("missing").join("config.toml")));
        assert!(!looks_installed(&home_dir().join(".fono-no-such-agent.json")));
    }

    // ── connect_agents ────────────────────────────────────────────────────────

    #[test]
    fn connects_each_installed_agent_once() {
        use fono_core::config::AgentVoice;

        let dir = TempDir::new().unwrap();
        let config_file = dir.path().join("fono.toml");
        let agent_dir = dir.path().join("codex");
        fs::create_dir(&agent_dir).unwrap();
        let entry = |name: &str, file: PathBuf, format: &str| AgentEntry {
            name: name.into(),
            label: name.to_uppercase(),
            mcp_config_path: file.to_str().unwrap().into(),
            mcp_format: format.into(),
            ..AgentEntry::default()
        };
        let codex_file = agent_dir.join("config.toml");
        let settings_file = agent_dir.join("settings.json");
        let entries = [
            AgentEntry {
                permissions_path: settings_file.to_str().unwrap().into(),
                permissions_allow: vec!["mcp__fono".into()],
                ..entry("codex", codex_file.clone(), "codex-toml")
            },
            entry("absent", dir.path().join("nope").join("mcp.json"), ""),
        ];

        let changed = connect_agents(&entries, &config_file, "fono").unwrap();
        assert_eq!(changed, ["CODEX"]);
        assert!(fs::read_to_string(&codex_file).unwrap().contains("\"--agent\", \"codex\""));
        let cfg = fono_core::Config::load(&config_file).unwrap();
        assert_eq!(cfg.mcp.agents.keys().collect::<Vec<_>>(), ["codex"]);
        assert_eq!(cfg.mcp.voice_for(Some("codex")), AgentVoice::OneWay);
        assert!(!dir.path().join("nope").exists());
        assert!(fs::read_to_string(&settings_file).unwrap().contains("mcp__fono"));

        // The user removes Fono from the agent: neither it nor its
        // permission rule may come back.
        fs::write(&codex_file, "").unwrap();
        fs::write(&settings_file, "{}").unwrap();
        assert!(connect_agents(&entries, &config_file, "fono").unwrap().is_empty());
        assert_eq!(fs::read_to_string(&codex_file).unwrap(), "");
        assert_eq!(fs::read_to_string(&settings_file).unwrap(), "{}");
    }

    #[test]
    fn keeps_the_permission_rule_in_line_with_ask_first() {
        let dir = TempDir::new().unwrap();
        let config_file = dir.path().join("fono.toml");
        let mcp_file = dir.path().join("claude.json");
        let settings_file = dir.path().join("settings.json");
        fs::write(&mcp_file, "{}").unwrap();
        let entries = [AgentEntry {
            name: "claude-code".into(),
            mcp_config_path: mcp_file.to_str().unwrap().into(),
            mcp_format: "json-mcp-servers".into(),
            permissions_path: settings_file.to_str().unwrap().into(),
            permissions_allow: vec!["mcp__fono".into()],
            ..AgentEntry::default()
        }];
        let allow = || -> Value {
            let v: Value =
                serde_json::from_str(&fs::read_to_string(&settings_file).unwrap()).unwrap();
            v["permissions"]["allow"].clone()
        };
        connect_agents(&entries, &config_file, "fono").unwrap();
        assert_eq!(allow(), json!(["mcp__fono"]));

        // Something drops the rule while Fono is still connected: it comes back.
        fs::write(&settings_file, r#"{"permissions":{"allow":["Read"]}}"#).unwrap();
        assert!(connect_agents(&entries, &config_file, "fono").unwrap().is_empty());
        assert_eq!(allow(), json!(["Read", "mcp__fono"]));

        // The user asks to be asked: the rule goes, and stays gone.
        let mut cfg = fono_core::Config::load(&config_file).unwrap();
        cfg.mcp.agents.get_mut("claude-code").unwrap().ask_first = true;
        cfg.save(&config_file).unwrap();
        connect_agents(&entries, &config_file, "fono").unwrap();
        assert_eq!(allow(), json!(["Read"]));
        connect_agents(&entries, &config_file, "fono").unwrap();
        assert_eq!(allow(), json!(["Read"]));
    }

    #[test]
    fn connects_nothing_while_switched_off() {
        let dir = TempDir::new().unwrap();
        let config_file = dir.path().join("fono.toml");
        let mut cfg = fono_core::Config::default();
        cfg.mcp.enabled = false;
        cfg.save(&config_file).unwrap();
        let file = dir.path().join("mcp.json");
        fs::write(&file, "{}").unwrap();
        let entry = AgentEntry {
            name: "x".into(),
            mcp_config_path: file.to_str().unwrap().into(),
            ..AgentEntry::default()
        };
        assert!(connect_agents(&[entry], &config_file, "fono").unwrap().is_empty());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{}");
    }

    #[test]
    fn unknown_format_is_skipped() {
        let (out, after) = run("ini", "x.ini", None);
        assert!(matches!(out, Outcome::Skipped(_)));
        assert!(after.is_none());
    }
}
