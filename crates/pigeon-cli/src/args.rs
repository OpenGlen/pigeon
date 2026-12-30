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

    /// Permission mode: default, accept-edits, auto, plan, bypass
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

    /// Open the TUI on an agent running in pigeond (a new one when no id is given)
    #[arg(short = 'a', long, num_args = 0..=1, default_missing_value = "", value_name = "AGENT", conflicts_with_all = ["resume", "continue_", "print"])]
    pub attach: Option<String>,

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
    /// Sub-agents the `task` tool can start here
    Subagents,
    /// Language servers (problems after edits, code navigation)
    Lsp {
        #[command(subcommand)]
        cmd: Option<LspCmd>,
    },
    /// MCP servers (tools from other programs and services)
    Mcp {
        #[command(subcommand)]
        cmd: Option<McpCmd>,
    },
    /// Tokens used, by day, project, model or session
    Usage {
        /// day, project, model or session
        #[arg(long, default_value = "day")]
        by: String,
        /// How many days back (today included)
        #[arg(long, default_value_t = 7)]
        days: u32,
    },
    /// Hooks: your commands run on session events (Claude Code compatible)
    Hooks {
        #[command(subcommand)]
        cmd: Option<HooksCmd>,
    },
    /// The agent's memories (this project's and global)
    Memory {
        #[command(subcommand)]
        cmd: Option<MemoryCmd>,
    },
    /// Skills available in this directory
    Skills {
        #[command(subcommand)]
        cmd: Option<SkillsCmd>,
    },
    /// Print a session as a turn-by-turn timeline
    Inspect { session: String },
    /// Open a saved session in the TUI, read-only
    Replay { session: String },
    /// The background session service (pigeond) used by Pigeon Desktop
    Daemon {
        #[command(subcommand)]
        cmd: DaemonCmd,
    },
    /// Sessions: running ones in the background service, and saved ones here
    #[command(alias = "agents")]
    Sessions {
        #[command(subcommand)]
        cmd: Option<SessionsCmd>,
    },
    /// Approvals and questions waiting in the background service
    Approvals {
        #[command(subcommand)]
        cmd: Option<ApprovalsCmd>,
    },
    /// Trust this project's own settings (.pigeon/config.toml, .mcp.json) as they are
    Trust {
        /// Only show what they ask for
        #[arg(long)]
        show: bool,
        /// Stop trusting them
        #[arg(long)]
        revoke: bool,
    },
    /// Tickets: approved plans, their steps and where they stand
    Tickets {
        #[command(subcommand)]
        cmd: Option<TicketsCmd>,
    },
    /// Questions sessions asked you (ask_user)
    Questions {
        #[command(subcommand)]
        cmd: Option<QuestionsCmd>,
    },
}

#[derive(Subcommand, Debug)]
pub enum TicketsCmd {
    /// This project's tickets (the default)
    List {
        /// Every project
        #[arg(long)]
        all: bool,
        /// Finished plans too
        #[arg(long)]
        done: bool,
    },
    /// A ticket with everything about it; a main ticket shows its complete plan
    Show { number: String },
    /// Work on a main ticket (its steps as they become ready) or on one step
    Start {
        number: String,
        /// Edit files without asking (commands still ask)
        #[arg(long)]
        accept_edits: bool,
        #[arg(short, long)]
        model: Option<String>,
    },
    /// Start no more steps
    Pause {
        number: String,
        /// Stop the sessions at work too
        #[arg(long)]
        stop: bool,
    },
    /// Go on with a ticket that needs you, in its latest session
    Continue { number: String },
    /// Mark a ticket done (and what's under it)
    Done { number: String },
    /// Open a ticket again
    Reopen { number: String },
    /// Cancel a ticket (nothing waits for it any more)
    Cancel { number: String },
    /// Say that a ticket's blockers are out of the way
    Resolve { number: String },
}

#[derive(Subcommand, Debug)]
pub enum QuestionsCmd {
    /// List waiting questions (the default)
    List,
    /// Answer one: an option number, an option label, or your own words
    Answer {
        id: String,
        /// e.g. `1`, `Postgres`, or "use SQLite but keep it optional"
        answer: Vec<String>,
    },
    /// Dismiss one without answering
    Dismiss { id: String },
}

#[derive(Subcommand, Debug)]
pub enum DaemonCmd {
    /// Is it running, and what is it doing?
    Status,
    /// Start it in the background
    Start,
    /// Stop it (running sessions are stopped)
    Stop,
    /// Run it in this terminal (what `start` launches)
    Run {
        #[arg(long)]
        socket: Option<PathBuf>,
    },
    /// Show the end of its log
    Logs {
        #[arg(short = 'n', long, default_value_t = 40)]
        lines: usize,
    },
}

#[derive(Subcommand, Debug)]
pub enum SessionsCmd {
    /// Running sessions, then saved ones in this directory (the default)
    List,
    /// Only the saved sessions in this directory
    Saved,
    /// Start a session on a task in the background service
    New {
        /// What the session should do
        prompt: String,
        /// Project folder (default: current directory)
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(short, long)]
        model: Option<String>,
        #[arg(long)]
        mode: Option<String>,
        #[arg(long)]
        title: Option<String>,
        /// Follow its progress here, answering approvals in this terminal
        #[arg(short, long)]
        watch: bool,
    },
    /// Send a follow-up message
    Send {
        id: String,
        text: String,
        /// Attach an image file (repeatable).
        #[arg(long = "image")]
        images: Vec<std::path::PathBuf>,
    },
    /// Stop the session's current request
    Stop { id: String },
    /// Remove a finished session from the running list (it stays saved)
    Archive { id: String },
    /// Print the session's conversation
    History { id: String },
    /// Follow events (all sessions, or one)
    Watch { id: Option<String> },
    /// Switch a session's model
    Model { id: String, model: String },
    /// Change a session's permission mode
    Mode { id: String, mode: String },
}

#[derive(Subcommand, Debug)]
pub enum ApprovalsCmd {
    /// List waiting approvals (the default)
    List,
    /// Answer one
    Answer {
        id: String,
        #[arg(value_enum)]
        answer: AnswerArg,
        /// Tell the agent why, or what to do instead (with deny)
        #[arg(long)]
        note: Option<String>,
    },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum AnswerArg {
    /// Allow this call
    Once,
    /// Allow, and save a rule for this project
    Project,
    /// Allow, and save a rule everywhere
    Global,
    /// Deny
    Deny,
}

#[derive(Subcommand, Debug)]
pub enum SkillsCmd {
    /// List skills (the default)
    List,
    /// Print a skill's instructions
    Show { name: String },
    /// Switch a skill off (saved in the global config)
    Disable { name: String },
    /// Switch a skill back on
    Enable { name: String },
}

#[derive(Subcommand, Debug)]
pub enum HooksCmd {
    /// List hooks and where they come from (the default)
    List,
    /// Allow this project's own hooks (.pigeon/, and .claude/ when imported) as they are now
    Trust,
    /// Run an event's hooks with a sample input and show what they decide
    Test {
        /// PreToolUse, PostToolUse, UserPromptSubmit, Stop, …
        event: String,
        /// Tool name for tool events (e.g. shell)
        #[arg(long)]
        tool: Option<String>,
        /// JSON for tool_input (tool events) or the prompt text (UserPromptSubmit)
        #[arg(long)]
        input: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum MemoryCmd {
    /// List memories (the default)
    List,
    /// Print a memory
    Show {
        name: String,
        #[arg(long)]
        global: bool,
    },
    /// Save a note (like `#` in the TUI)
    Add {
        text: String,
        #[arg(long)]
        global: bool,
    },
    /// Delete a memory
    Rm {
        name: String,
        #[arg(long)]
        global: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum McpCmd {
    /// List servers with their source and whether they are on (the default)
    List,
    /// Add a server: `pigeon mcp add NAME -- COMMAND ARGS…` or `pigeon mcp add NAME --url URL`
    Add {
        name: String,
        /// Remote server address (streamable HTTP)
        #[arg(long)]
        url: Option<String>,
        /// HTTP header, e.g. --header "Authorization: Bearer ${keychain:github}"
        #[arg(long = "header")]
        headers: Vec<String>,
        /// Sign in with OAuth (then run `pigeon mcp login NAME`)
        #[arg(long)]
        oauth: bool,
        /// Environment variable for a local server, e.g. --env KEY=value
        #[arg(long = "env")]
        env: Vec<String>,
        /// Seconds a tool call may take (default 120)
        #[arg(long)]
        timeout: Option<u64>,
        /// Save in this project's .pigeon/config.toml instead of the global config
        #[arg(long)]
        project: bool,
        /// The command and its arguments (after --)
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Add a ready-made server: playwright or chrome-devtools
    AddPreset {
        preset: String,
        /// Run the browser without a window
        #[arg(long)]
        headless: bool,
        #[arg(long)]
        project: bool,
    },
    /// Remove a server from Pigeon's config
    Remove {
        name: String,
        #[arg(long)]
        project: bool,
    },
    /// Turn a server on (also Claude Code's)
    Enable { name: String },
    /// Turn a server off (also Claude Code's)
    Disable { name: String },
    /// Connect to a server and show its tools, prompts and resources
    Test { name: String },
    /// Sign in to a remote server (opens your browser)
    Login { name: String },
    /// Forget a remote server's sign-in
    Logout { name: String },
    /// Show the end of a server's log
    Logs {
        name: String,
        #[arg(short = 'n', long, default_value_t = 40)]
        lines: usize,
    },
}

#[derive(Subcommand, Debug)]
pub enum LspCmd {
    /// Which language servers are known and installed (the default)
    Status,
    /// Install one (shows the command and asks first; never uses sudo)
    Install { name: String },
}
