//! Configuration (`config.toml`), API keys (environment + OS keychain),
//! instruction files and resolving `provider:model` names.

pub mod frontmatter;
pub mod keys;
pub mod pricing;
pub mod rules;
pub mod runtime;
pub mod skills;
pub mod subagents;
pub mod trust;
pub mod usage;

pub use runtime::{NoProvider, ProviderEntry, Runtime};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use pigeon_core::prompt::InstructionFile;
use pigeon_providers::{Kind, ProviderSpec, presets};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// `provider:model`, e.g. `anthropic:claude-opus-5-5` or `ollama:gemma4:e4b`.
    pub model: Option<String>,
    pub mode: Option<String>,
    pub effort: Option<String>,
    pub max_turns: Option<u32>,
    pub max_tokens: Option<u32>,
    /// Tool output longer than this many characters is shortened.
    pub output_limit: Option<usize>,
    pub theme: Option<String>,
    /// `rounded` (default) or `plain`.
    pub borders: Option<String>,
    /// Capture the mouse for scrolling and selection (default true). Set to
    /// false to use the terminal's own text selection instead.
    pub mouse: Option<bool>,
    pub providers: BTreeMap<String, ProviderConfig>,
    pub web_search: WebSearchConfig,
    pub permissions: PermissionsConfig,
    pub daemon: DaemonConfig,
    pub skills: SkillsConfig,
    pub subagents: SubagentsConfig,
    pub mcp: McpConfig,
    pub lsp: LspConfig,
    /// Per-model settings: `[models."ollama:llava"] vision = true`.
    pub models: BTreeMap<String, ModelEntry>,
    pub images: ImagesConfig,
    pub desktop: DesktopConfig,
    pub compaction: CompactionConfig,
    /// `[hooks] import_claude` and `[[hooks.<Event>]]` groups (read by pigeon-hooks,
    /// which also keeps track of which file each came from).
    pub hooks: HooksConfig,
    pub budget: BudgetConfig,
}

/// Token budgets, e.g. `per_session = "2M"` (`per_agent` also works), `daily = "20M"` (or numbers).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BudgetConfig {
    #[serde(alias = "per_session")]
    pub per_agent: Option<toml::Value>,
    pub daily: Option<toml::Value>,
}

impl BudgetConfig {
    pub fn budget(&self) -> pigeon_core::budget::Budget {
        let parse = |v: &Option<toml::Value>| match v {
            Some(toml::Value::Integer(n)) if *n > 0 => Some(*n as u64),
            Some(toml::Value::Float(f)) if *f > 0.0 => Some(*f as u64),
            Some(toml::Value::String(s)) => pigeon_core::budget::parse_tokens(s).filter(|n| *n > 0),
            _ => None,
        };
        pigeon_core::budget::Budget {
            per_agent: parse(&self.per_agent),
            daily: parse(&self.daily),
        }
    }
}

/// Hooks as in Claude Code: event name → groups of `{matcher, hooks}`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HooksConfig {
    /// Also run the hooks in Claude Code's settings.json files (default false).
    pub import_claude: Option<bool>,
    #[serde(flatten)]
    pub events: BTreeMap<String, Vec<HookGroup>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HookGroup {
    /// Regex on the tool name (tool events); empty or `*` matches everything.
    pub matcher: Option<String>,
    pub hooks: Vec<HookCommand>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HookCommand {
    /// Only `command` is supported.
    #[serde(rename = "type")]
    pub kind: String,
    pub command: String,
    /// Seconds (default 60).
    pub timeout: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelEntry {
    /// Whether the model reads images (overrides Pigeon's guess).
    pub vision: Option<bool>,
    /// Tokens the model takes in (overrides what Pigeon finds out).
    pub context_window: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompactionConfig {
    /// Summarize older messages automatically near the context limit (default true).
    pub auto: Option<bool>,
    /// Fraction of the context window that triggers it (default 0.85).
    pub threshold: Option<f64>,
    /// Recent turns kept word for word (default 2).
    pub keep_recent_turns: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ImagesConfig {
    /// Images kept in requests; older ones are replaced by a note (default 5).
    pub keep_recent: Option<usize>,
    /// Longest edge images are scaled down to (default 1568).
    pub max_edge: Option<u32>,
}

/// Computer use: screenshots and mouse/keyboard control.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DesktopConfig {
    /// Offer the `computer` tool (default true).
    pub enabled: Option<bool>,
    /// Take a screenshot after each mouse/keyboard action (default true).
    pub screenshot_after_action: Option<bool>,
    /// Wait before that screenshot, in milliseconds (default 500).
    pub settle_ms: Option<u64>,
    /// Per permission mode: `default = { screenshot = "ask", input = "ask" }`.
    /// Values: `allow`, `ask`, `once`, `deny`.
    pub permissions: BTreeMap<String, DesktopPolicy>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DesktopPolicy {
    pub screenshot: Option<String>,
    pub input: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LspConfig {
    /// Turn language servers off entirely.
    pub enabled: Option<bool>,
    /// Server names that are switched off (built-in or configured).
    pub disabled: Vec<String>,
    /// How long to wait for problems after an edit, in milliseconds (default 1500).
    pub diagnostics_wait_ms: Option<u64>,
    pub servers: BTreeMap<String, LspServerEntry>,
}

/// A language server (like Claude Code's `.lsp.json` entries).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LspServerEntry {
    pub command: Option<String>,
    pub args: Vec<String>,
    /// File extension to language id, e.g. `{ ".go" = "go" }`.
    pub extensions: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub initialization_options: Option<toml::Value>,
    pub settings: Option<toml::Value>,
    /// Seconds (default 30).
    pub startup_timeout: Option<u64>,
    /// Seconds (default 60).
    pub request_timeout: Option<u64>,
    /// Report problems after edits (default true).
    pub diagnostics: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpConfig {
    /// Server names that are switched off (also Claude Code's servers).
    pub disabled: Vec<String>,
    /// `auto` (default), `always` or `never`: load MCP tool definitions on demand.
    pub tool_search: Option<String>,
    /// Seconds to wait for servers before the first request (default 20).
    pub startup_timeout: Option<u64>,
    /// Also use Claude Code's servers (~/.claude.json, .mcp.json). Default true.
    pub import_claude: Option<bool>,
    pub servers: BTreeMap<String, McpServerEntry>,
}

/// One MCP server: `command` (+ `args`, `env`, `cwd`) for a local server, or
/// `url` (+ `headers`, `oauth`) for a remote one. `${VAR}`, `${VAR:-default}`
/// and `${keychain:name}` are expanded in strings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpServerEntry {
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub oauth: Option<bool>,
    /// Seconds a tool call may take (default 120).
    pub timeout: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SubagentsConfig {
    /// Model per sub-agent, e.g. `explore = "ollama:qwen3:8b"`.
    pub models: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SkillsConfig {
    /// Skill names that are switched off.
    pub disabled: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DaemonConfig {
    /// Minutes with no agents and no clients before `pigeond` exits (default 10, 0 = never).
    pub idle_minutes: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProviderConfig {
    /// For custom providers: `anthropic`, `openai_compat` or `gemini`.
    pub kind: Option<String>,
    pub base_url: Option<String>,
    /// Environment variable holding the key.
    pub key_env: Option<String>,
    pub effort: Option<String>,
    pub max_completion_tokens: Option<bool>,
    pub stream_with_tools: Option<bool>,
    pub models_url: Option<String>,
    pub headers: BTreeMap<String, String>,
    /// Anthropic: how long cached prompt prefixes live (`5m` or `1h`).
    pub cache_ttl: Option<String>,
    /// Model used when this provider is picked without a model name.
    pub default_model: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebSearchConfig {
    pub searxng_url: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PermissionsConfig {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

/// Platform directories.
#[derive(Clone, Debug)]
pub struct Dirs {
    pub config: PathBuf,
    pub data: PathBuf,
    pub state: PathBuf,
}

impl Dirs {
    pub fn detect() -> Result<Self> {
        if let Ok(home) = std::env::var("PIGEON_HOME") {
            let h = PathBuf::from(home);
            return Ok(Self {
                config: h.join("config"),
                data: h.join("data"),
                state: h.join("state"),
            });
        }
        let pd = directories::ProjectDirs::from("", "", "pigeon")
            .ok_or_else(|| anyhow!("cannot find a home directory"))?;
        let state = pd
            .state_dir()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| pd.data_local_dir().join("state"));
        Ok(Self {
            config: pd.config_dir().to_path_buf(),
            data: pd.data_dir().to_path_buf(),
            state,
        })
    }
    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }
    pub fn sessions_for(&self, cwd: &Path) -> PathBuf {
        self.data
            .join("sessions")
            .join(pigeon_core::session::project_key(cwd))
    }
    pub fn logs(&self) -> PathBuf {
        self.state.join("logs")
    }
    pub fn themes(&self) -> PathBuf {
        self.config.join("themes")
    }
}

/// Where each setting came from (for `pigeon config`).
#[derive(Clone, Debug, Default)]
pub struct Loaded {
    pub config: Config,
    pub files: Vec<PathBuf>,
    /// What the project asks for and doesn't get until the user trusts it.
    pub untrusted: Vec<String>,
}

pub fn read_file(path: &Path) -> Result<Config> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("in {}", path.display()))
}

/// Global config merged with the project's `.pigeon/config.toml` (project wins).
pub fn load(dirs: &Dirs, cwd: &Path) -> Result<Loaded> {
    let mut loaded = Loaded::default();
    let global = dirs.config_file();
    if global.exists() {
        loaded.config = read_file(&global)?;
        loaded.files.push(global);
    }
    let project = cwd.join(".pigeon").join("config.toml");
    if project.exists() {
        let trusted = trust::is_trusted(dirs, cwd);
        let p = match read_file(&project) {
            Ok(p) if trusted => Config {
                // Not even a trusted project turns every question off.
                mode: p.mode.clone().filter(|m| m != "bypass"),
                ..p
            },
            Ok(p) => trust::restrict(p),
            Err(e) if trusted => return Err(e),
            Err(_) => Config::default(),
        };
        merge(&mut loaded.config, p);
        loaded.files.push(project);
    }
    if !trust::is_trusted(dirs, cwd) {
        loaded.untrusted = trust::wants(cwd);
    }
    // Rules the user saved for this project.
    let rules = trust::rules_file(dirs, cwd);
    if rules.exists() {
        let r = read_file(&rules)?;
        loaded.config.permissions.allow.extend(r.permissions.allow);
        loaded.config.permissions.deny.extend(r.permissions.deny);
        loaded.files.push(rules);
    }
    Ok(loaded)
}

fn merge(base: &mut Config, o: Config) {
    macro_rules! take {
        ($($f:ident),*) => { $( if o.$f.is_some() { base.$f = o.$f; } )* };
    }
    take!(
        model,
        mode,
        effort,
        max_turns,
        max_tokens,
        output_limit,
        theme,
        borders,
        mouse
    );
    for (k, v) in o.providers {
        base.providers.insert(k, v);
    }
    if o.daemon.idle_minutes.is_some() {
        base.daemon.idle_minutes = o.daemon.idle_minutes;
    }
    if o.web_search.searxng_url.is_some() {
        base.web_search.searxng_url = o.web_search.searxng_url;
    }
    base.permissions.allow.extend(o.permissions.allow);
    base.permissions.deny.extend(o.permissions.deny);
    for name in o.mcp.disabled {
        if !base.mcp.disabled.contains(&name) {
            base.mcp.disabled.push(name);
        }
    }
    if o.mcp.tool_search.is_some() {
        base.mcp.tool_search = o.mcp.tool_search;
    }
    if o.mcp.import_claude.is_some() {
        base.mcp.import_claude = o.mcp.import_claude;
    }
    if o.mcp.startup_timeout.is_some() {
        base.mcp.startup_timeout = o.mcp.startup_timeout;
    }
    if o.lsp.enabled.is_some() {
        base.lsp.enabled = o.lsp.enabled;
    }
    if o.lsp.diagnostics_wait_ms.is_some() {
        base.lsp.diagnostics_wait_ms = o.lsp.diagnostics_wait_ms;
    }
    for name in o.lsp.disabled {
        if !base.lsp.disabled.contains(&name) {
            base.lsp.disabled.push(name);
        }
    }
    for (k, v) in o.lsp.servers {
        base.lsp.servers.insert(k, v);
    }
    for (k, v) in o.models {
        base.models.insert(k, v);
    }
    if o.images.keep_recent.is_some() {
        base.images.keep_recent = o.images.keep_recent;
    }
    if o.images.max_edge.is_some() {
        base.images.max_edge = o.images.max_edge;
    }
    if o.budget.per_agent.is_some() {
        base.budget.per_agent = o.budget.per_agent;
    }
    if o.budget.daily.is_some() {
        base.budget.daily = o.budget.daily;
    }
    if o.hooks.import_claude.is_some() {
        base.hooks.import_claude = o.hooks.import_claude;
    }
    if o.compaction.auto.is_some() {
        base.compaction.auto = o.compaction.auto;
    }
    if o.compaction.threshold.is_some() {
        base.compaction.threshold = o.compaction.threshold;
    }
    if o.compaction.keep_recent_turns.is_some() {
        base.compaction.keep_recent_turns = o.compaction.keep_recent_turns;
    }
    if o.desktop.enabled.is_some() {
        base.desktop.enabled = o.desktop.enabled;
    }
    if o.desktop.screenshot_after_action.is_some() {
        base.desktop.screenshot_after_action = o.desktop.screenshot_after_action;
    }
    if o.desktop.settle_ms.is_some() {
        base.desktop.settle_ms = o.desktop.settle_ms;
    }
    for (k, v) in o.desktop.permissions {
        base.desktop.permissions.insert(k, v);
    }
    for (k, v) in o.mcp.servers {
        base.mcp.servers.insert(k, v);
    }
    for (k, v) in o.subagents.models {
        base.subagents.models.insert(k, v);
    }
    for name in o.skills.disabled {
        if !base.skills.disabled.contains(&name) {
            base.skills.disabled.push(name);
        }
    }
}

/// Instruction files: the global PIGEON.md, then PIGEON.md / AGENTS.md /
/// CLAUDE.md in every directory from the filesystem root down to `cwd`.
pub fn instruction_files(dirs: &Dirs, cwd: &Path) -> Vec<InstructionFile> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |p: PathBuf| add_instruction_file(&p, 0, &mut seen, &mut out);
    push(dirs.config.join("PIGEON.md"));
    // Claude Code's global instructions, like its project CLAUDE.md files.
    if let Some(home) = std::env::var_os("HOME") {
        push(PathBuf::from(home).join(".claude/CLAUDE.md"));
    }
    let mut chain: Vec<&Path> = cwd.ancestors().collect();
    chain.reverse();
    for d in chain {
        for name in ["PIGEON.md", "AGENTS.md", "CLAUDE.md"] {
            push(d.join(name));
        }
    }
    out
}

/// Add a file and the files it imports with `@path` (relative to the file,
/// `~/` for home), up to 5 levels deep; each file once.
fn add_instruction_file(
    p: &Path,
    depth: usize,
    seen: &mut std::collections::HashSet<PathBuf>,
    out: &mut Vec<InstructionFile>,
) {
    let key = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    if depth > 5 || !seen.insert(key) {
        return;
    }
    let Ok(c) = std::fs::read_to_string(p) else {
        return;
    };
    if c.trim().is_empty() {
        return;
    }
    let base = p.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut imports = Vec::new();
    let mut in_code = false;
    for line in c.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        for w in line.split_whitespace() {
            let Some(rest) = w.strip_prefix('@') else {
                continue;
            };
            let rest = rest.trim_end_matches([',', '.', ')', ';', ':']);
            if rest.is_empty() || rest.contains("://") {
                continue;
            }
            let path = match rest.strip_prefix("~/") {
                Some(r) => std::env::var_os("HOME").map(|h| PathBuf::from(h).join(r)),
                None if rest.starts_with('/') => Some(PathBuf::from(rest)),
                None => Some(base.join(rest)),
            };
            if let Some(path) = path.filter(|p| p.is_file()) {
                imports.push(path);
            }
        }
    }
    out.push(InstructionFile {
        path: p.to_path_buf(),
        content: c,
    });
    for i in imports {
        add_instruction_file(&i, depth + 1, seen, out);
    }
}

/// The agent's memory folders: (this project's, global).
pub fn memory_stores(
    dirs: &Dirs,
    cwd: &Path,
) -> (
    pigeon_core::memory::MemoryStore,
    pigeon_core::memory::MemoryStore,
) {
    (
        pigeon_core::memory::MemoryStore::new(
            dirs.data
                .join("memory")
                .join(pigeon_core::session::project_key(cwd)),
            "project",
        ),
        pigeon_core::memory::MemoryStore::new(dirs.config.join("memory"), "global"),
    )
}

/// A resolved model choice.
#[derive(Clone, Debug)]
pub struct ModelChoice {
    pub spec: ProviderSpec,
    pub model: String,
    pub label: String,
    pub effort: Option<String>,
}

/// Names of every provider: presets plus custom ones from config.
pub fn provider_names(cfg: &Config) -> Vec<String> {
    let mut v: Vec<String> = presets::PRESETS
        .iter()
        .map(|p| p.name.to_string())
        .collect();
    for k in cfg.providers.keys() {
        if !v.contains(k) {
            v.push(k.clone());
        }
    }
    v
}

/// Build the provider spec for `name`, applying config overrides and finding the key.
pub fn provider_spec(cfg: &Config, name: &str) -> Result<ProviderSpec> {
    let pc = cfg.providers.get(name).cloned().unwrap_or_default();
    let mut spec = match presets::preset(name) {
        Some(p) => ProviderSpec::from_preset(p, None),
        None => {
            let kind: Kind = pc
                .kind
                .as_deref()
                .ok_or_else(|| anyhow!("unknown provider '{name}'. Known: {}. Custom providers need `kind` and `base_url` in [providers.{name}].", provider_names(cfg).join(", ")))?
                .parse()
                .map_err(|e: String| anyhow!(e))?;
            let base = pc
                .base_url
                .clone()
                .ok_or_else(|| anyhow!("[providers.{name}] needs base_url"))?;
            ProviderSpec {
                name: name.into(),
                kind,
                base_url: base,
                api_key: None,
                max_completion_tokens: false,
                stream_with_tools: true,
                models_url: None,
                headers: Vec::new(),
                cache_ttl: None,
            }
        }
    };
    if let Some(b) = &pc.base_url {
        spec.base_url = b.clone();
    }
    if let Some(v) = pc.max_completion_tokens {
        spec.max_completion_tokens = v;
    }
    if let Some(v) = pc.stream_with_tools {
        spec.stream_with_tools = v;
    }
    if pc.models_url.is_some() {
        spec.models_url = pc.models_url.clone();
    }
    if pc.cache_ttl.is_some() {
        spec.cache_ttl = pc.cache_ttl.clone();
    }
    spec.headers = pc
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    spec.api_key = keys::find(name, pc.key_env.as_deref()).map(|(k, _)| k);
    Ok(spec)
}

/// Parse `provider:model`. The provider is the part before the first `:`
/// (model ids may contain more colons, e.g. `ollama:gemma4:e4b`).
pub fn resolve_model(cfg: &Config, name: &str) -> Result<ModelChoice> {
    let (prov, model) = match name.split_once(':') {
        Some((p, m)) if provider_names(cfg).iter().any(|n| n == p) => {
            (p.to_string(), m.to_string())
        }
        _ => {
            if provider_names(cfg).iter().any(|n| n == name) {
                let m = cfg
                    .providers
                    .get(name)
                    .and_then(|p| p.default_model.clone())
                    .or_else(|| {
                        presets::preset(name).and_then(|p| p.default_model.map(String::from))
                    })
                    .ok_or_else(|| anyhow!("pick a model for {name}, e.g. {name}:<model-id>"))?;
                (name.to_string(), m)
            } else {
                bail!(
                    "'{name}' is not a known provider:model. Use e.g. anthropic:claude-opus-5-5 or ollama:<model>. Providers: {}",
                    provider_names(cfg).join(", ")
                );
            }
        }
    };
    if model.is_empty() {
        bail!("no model given after '{prov}:'");
    }
    let spec = provider_spec(cfg, &prov)?;
    let effort = cfg
        .providers
        .get(&prov)
        .and_then(|p| p.effort.clone())
        .or_else(|| cfg.effort.clone());
    Ok(ModelChoice {
        label: format!("{prov}:{model}"),
        spec,
        model,
        effort,
    })
}

/// Whether the chosen model reads images: config, then what the name tells,
/// then (Ollama) the server's own answer. Unknown means no.
pub async fn model_vision(
    cfg: &Config,
    choice: &ModelChoice,
    http: &pigeon_providers::reqwest::Client,
) -> bool {
    if let Some(v) = cfg.models.get(&choice.label).and_then(|m| m.vision) {
        return v;
    }
    if let Some(v) = pigeon_providers::vision::known(choice.spec.kind, &choice.model) {
        return v;
    }
    pigeon_providers::vision::probe(&choice.spec, &choice.model, http)
        .await
        .unwrap_or(false)
}

/// The desktop permission table from `[desktop.permissions]` (defaults for
/// cells left out). Bad values are reported and skipped.
pub fn desktop_policy(cfg: &Config) -> pigeon_core::DesktopPolicy {
    let mut p = pigeon_core::DesktopPolicy::default();
    for (mode, cell) in &cfg.desktop.permissions {
        let parse = |v: &Option<String>| {
            v.as_deref().and_then(|s| match s.parse() {
                Ok(r) => Some(r),
                Err(e) => {
                    tracing::warn!("[desktop.permissions] {mode}: {e}");
                    None
                }
            })
        };
        if let Err(e) = p.set(mode, parse(&cell.screenshot), parse(&cell.input)) {
            tracing::warn!("{e}");
        }
    }
    p
}

/// Computer-use options from `[desktop]`, or None when it's turned off.
pub fn computer_options(cfg: &Config) -> Option<(bool, u64)> {
    if cfg.desktop.enabled == Some(false) {
        return None;
    }
    Some((
        cfg.desktop.screenshot_after_action.unwrap_or(true),
        cfg.desktop.settle_ms.unwrap_or(500).min(10_000),
    ))
}

/// Assumed for models nothing is known about. If it's too large, the agent
/// compacts and retries when the provider rejects the request.
pub const DEFAULT_WINDOW: u64 = 128_000;

/// The model's context window: config, then what the provider reports, then a
/// table of known models, then [`DEFAULT_WINDOW`] (a guess, see
/// `pricing::window_guessed`). Remembered for `pricing::context_window`.
pub async fn model_context_window(
    cfg: &Config,
    choice: &ModelChoice,
    http: &pigeon_providers::reqwest::Client,
) -> u64 {
    let mut guessed = false;
    let w = match cfg.models.get(&choice.label).and_then(|m| m.context_window) {
        Some(w) => w,
        None => {
            match pigeon_providers::limits::probe_window(&choice.spec, &choice.model, http).await {
                Some(w) => w,
                None => pigeon_providers::limits::known_window(choice.spec.kind, &choice.model)
                    .unwrap_or_else(|| {
                        guessed = true;
                        DEFAULT_WINDOW
                    }),
            }
        }
    };
    pricing::remember_window(&choice.label, w, guessed);
    w
}

/// `[compaction]` as the agent's settings: (auto, threshold, keep_recent_turns).
pub fn compaction(cfg: &Config) -> (bool, f64, usize) {
    (
        cfg.compaction.auto.unwrap_or(true),
        cfg.compaction.threshold.unwrap_or(0.85).clamp(0.05, 0.98),
        cfg.compaction.keep_recent_turns.unwrap_or(2).max(1),
    )
}

/// The image store for an agent, from `[images]`.
pub fn image_store(cfg: &Config, dirs: &Dirs) -> pigeon_core::ImageStore {
    let mut s = pigeon_core::ImageStore::new(dirs.data.join("images"));
    if let Some(e) = cfg.images.max_edge {
        s.max_edge = e.clamp(256, 4096);
    }
    s
}

/// Model to use when none is configured: Anthropic if a key exists, otherwise
/// the first model of a running local Ollama. `None` means ask the user.
pub async fn default_model(
    cfg: &Config,
    http: &pigeon_providers::reqwest::Client,
) -> Option<String> {
    if let Some(m) = &cfg.model {
        return Some(m.clone());
    }
    if keys::find("anthropic", None).is_some() {
        return Some("anthropic:claude-opus-5-5".into());
    }
    let spec = provider_spec(cfg, "ollama").ok()?;
    let models = pigeon_providers::models::list_models(&spec, http)
        .await
        .ok()?;
    models.first().map(|m| format!("ollama:{}", m.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_merge() {
        let a: Config = toml::from_str(
            r#"
model = "anthropic:claude-opus-5-5"
[permissions]
allow = ["shell:cargo test*"]
[providers.my-vllm]
kind = "openai_compat"
base_url = "http://gpu:8000/v1"
"#,
        )
        .unwrap();
        let b: Config = toml::from_str(
            "model = \"ollama:gemma4:e4b\"\n[permissions]\ndeny = [\"shell:rm*\"]\n",
        )
        .unwrap();
        let mut m = a.clone();
        merge(&mut m, b);
        assert_eq!(m.model.as_deref(), Some("ollama:gemma4:e4b"));
        assert_eq!(m.permissions.allow.len(), 1);
        assert_eq!(m.permissions.deny.len(), 1);
        assert!(toml::from_str::<Config>("nope = 1").is_err());
    }

    #[test]
    fn resolves_models() {
        let cfg: Config = toml::from_str(
            "[providers.my-vllm]\nkind = \"openai_compat\"\nbase_url = \"http://gpu:8000/v1\"\n",
        )
        .unwrap();
        let c = resolve_model(&cfg, "ollama:gemma4:e4b").unwrap();
        assert_eq!(c.model, "gemma4:e4b");
        assert_eq!(c.spec.base_url, "http://localhost:11434/v1");
        let c = resolve_model(&cfg, "my-vllm:qwen").unwrap();
        assert_eq!(c.spec.base_url, "http://gpu:8000/v1");
        let c = resolve_model(&cfg, "anthropic").unwrap();
        assert_eq!(c.model, "claude-opus-5-5");
        assert!(resolve_model(&cfg, "nope:x").is_err());
        assert!(resolve_model(&cfg, "openrouter").is_err());
    }

    #[test]
    fn finds_instruction_files() {
        let d = tempfile::tempdir().unwrap();
        let sub = d.path().join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(d.path().join("a/AGENTS.md"), "outer").unwrap();
        std::fs::write(sub.join("PIGEON.md"), "inner").unwrap();
        let dirs = Dirs {
            config: d.path().join("cfg"),
            data: d.path().join("data"),
            state: d.path().join("st"),
        };
        // Only this test's files (the user's own ~/.claude/CLAUDE.md may load too).
        let f: Vec<_> = instruction_files(&dirs, &sub)
            .into_iter()
            .filter(|f| f.path.starts_with(d.path()))
            .collect();
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].content, "outer");
        assert_eq!(f[1].content, "inner");
    }

    #[test]
    fn instruction_imports() {
        let t = tempfile::tempdir().unwrap();
        let proj = t.path().join("proj");
        std::fs::create_dir_all(proj.join("docs")).unwrap();
        std::fs::write(
            proj.join("PIGEON.md"),
            "Rules.\nSee @docs/style.md and @missing.md.\n```\n@docs/ignored.md\n```\n",
        )
        .unwrap();
        std::fs::write(
            proj.join("docs/style.md"),
            "Use tabs. Back to @../PIGEON.md\n",
        )
        .unwrap();
        std::fs::write(proj.join("docs/ignored.md"), "never loaded").unwrap();
        let dirs = Dirs {
            config: t.path().join("cfg"),
            data: t.path().join("data"),
            state: t.path().join("state"),
        };
        let files = instruction_files(&dirs, &proj);
        let names: Vec<String> = files
            .iter()
            .map(|f| f.path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(
            names.ends_with(&["PIGEON.md".to_string(), "style.md".to_string()]),
            "{names:?}"
        );
        assert_eq!(
            names.iter().filter(|n| *n == "PIGEON.md").count(),
            1,
            "the loop back is ignored"
        );
        assert!(!names.contains(&"ignored.md".to_string()));
    }
}
