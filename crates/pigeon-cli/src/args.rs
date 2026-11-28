use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser, Debug)]
#[command(
    name = "pigeon",
    version,
    about = "An open, model-agnostic coding agent for the terminal",
    args_conflicts_with_subcommands = true
)]
pub struct Args {
    /// Run one task without the TUI and print the result ("-" reads the task from stdin)
    #[arg(short = 'p', long = "print", value_name = "TASK")]
    pub print: Option<String>,

    /// Headless output format
    #[arg(long, value_enum, default_value_t = Output::Text, requires = "print")]
    pub output: Output,

    /// Model as provider:model, e.g. anthropic:claude-opus-5-5 or ollama:gemma4:e4b
    #[arg(short, long)]
    pub model: Option<String>,

    /// Permission mode: default, accept-edits, plan, bypass
    #[arg(long)]
    pub mode: Option<String>,

    /// Reasoning effort where the model supports it: low, medium, high, xhigh, max
    #[arg(long)]
    pub effort: Option<String>,

    /// Continue the most recent session in this directory
    #[arg(short = 'c', long = "continue", conflicts_with = "resume")]
    pub continue_: bool,

    /// Resume a session (opens a picker in the TUI when no id is given)
    #[arg(short = 'r', long, num_args = 0..=1, default_missing_value = "", value_name = "ID")]
    pub resume: Option<String>,

    /// Stop after this many model calls per request
    #[arg(long)]
    pub max_turns: Option<u32>,

    /// Pause before every model call and tool call
    #[arg(long)]
    pub step: bool,

    /// Save raw requests and responses next to the session file
    #[arg(long)]
    pub debug_http: bool,

    /// Log level for the log file (error, warn, info, debug, trace) or a filter like pigeon_core=debug
    #[arg(long, env = "PIGEON_LOG")]
    pub log_level: Option<String>,

    /// Record every model response to this file (for replay and tests)
    #[arg(long, hide = true)]
    pub record: Option<PathBuf>,

    /// Play model responses from a recording instead of calling a model
    #[arg(long, hide = true)]
    pub replay: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Option<Cmd>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum Output {
    Text,
    Json,
    StreamJson,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Save an API key in the OS keychain
    Login { provider: String },
    /// Remove an API key from the OS keychain
    Logout { provider: String },
    /// Show the merged configuration and where each part came from
    Config,
    /// Check keys, provider reachability, web search and paths
    Doctor,
    /// List saved sessions for this directory
    Sessions,
    /// Print a session as a turn-by-turn timeline
    Inspect { session: String },
    /// Open a saved session in the TUI, read-only
    Replay { session: String },
}
