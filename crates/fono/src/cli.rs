// SPDX-License-Identifier: GPL-3.0-only
//! Clap-powered CLI surface + dispatch to daemon / subcommands.

use anyhow::{Context, Result};
use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::Shell;
use fono_core::{Config, Paths, Secrets};
use fono_ipc::{Request, Response};

use crate::{agent_setup, daemon, doctor, wizard};

#[derive(Debug, Parser)]
#[command(
    name = "fono",
    version,
    about = "Lightweight native voice dictation for Linux, Windows, and macOS.",
    long_about = "Lightweight native voice dictation for Linux, Windows, and macOS.\n\n\
        Run `fono` with no subcommand to start the background daemon (the \
        first-run wizard launches automatically when no config exists)."
)]
pub struct Cli {
    /// Enable debug logging (`-vv` for trace + file/line).
    #[arg(long = "debug", short = 'v', action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,

    /// Silence everything below `warn`.
    #[arg(long = "quiet", short = 'q', global = true)]
    pub quiet: bool,

    #[command(subcommand)]
    pub cmd: Option<Cmd>,
}

/// Effective log verbosity derived from `--debug` / `--quiet` flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verbosity {
    Quiet,
    Info,
    Debug,
    Trace,
}

impl Verbosity {
    pub fn as_filter(self) -> &'static str {
        // Targets demoted at default verbosity so the INFO-level model-load
        // chatter from whisper.cpp / llama.cpp / ggml stays out of normal
        // startup output. Re-enable any of them on demand with e.g.
        // `FONO_LOG=llama-cpp-2=info`.
        //
        // `llama-cpp-2=error` (rather than `=warn`) intentionally hides two
        // chronic, harmless warnings that fire on every model load and every
        // inference call respectively:
        //   1. `control-looking token: ... '</s>' was not control-type` —
        //      cosmetic Qwen2.5 GGUF metadata quirk; llama.cpp overrides
        //      the type internally and continues correctly.
        //   2. `n_ctx_seq (N) < n_ctx_train (M) -- the full capacity of the
        //      model will not be utilized` — informational, not an error;
        //      cleanup prompts never need the model's full training ctx.
        // Real load / inference errors propagate via `anyhow` from
        // `LlamaModel::load_from_file` / `ctx.decode` and surface with full
        // context regardless of this filter.
        match self {
            Self::Quiet => {
                "warn,whisper_rs::ggml_logging_hook=warn,whisper_rs::whisper_logging_hook=warn,\
                 llama-cpp-2=error"
            }
            Self::Info => {
                "info,whisper_rs::ggml_logging_hook=warn,whisper_rs::whisper_logging_hook=warn,\
                 llama-cpp-2=error"
            }
            Self::Debug => {
                "fono=debug,fono_core=debug,fono_hotkey=debug,fono_tray=debug,\
                fono_audio=debug,fono_stt=debug,fono_polish=debug,fono_inject=debug,\
                fono_ipc=debug,fono_download=debug,whisper_rs::ggml_logging_hook=warn,\
                whisper_rs::whisper_logging_hook=warn,llama-cpp-2=warn,info"
            }
            Self::Trace => {
                "fono=trace,fono_core=trace,fono_hotkey=trace,fono_tray=trace,\
                fono_audio=trace,fono_stt=trace,fono_polish=trace,fono_inject=trace,\
                fono_ipc=trace,fono_download=trace,whisper_rs::ggml_logging_hook=warn,\
                whisper_rs::whisper_logging_hook=warn,llama-cpp-2=info,debug"
            }
        }
    }

    pub fn is_trace(self) -> bool {
        matches!(self, Self::Trace)
    }
}

impl Cli {
    pub fn verbosity(&self) -> Verbosity {
        if self.quiet {
            Verbosity::Quiet
        } else {
            match self.verbose {
                0 => Verbosity::Info,
                1 => Verbosity::Debug,
                _ => Verbosity::Trace,
            }
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Toggle recording on the running daemon.
    Toggle,
    /// Cancel any in-flight activity on the running daemon: aborts an
    /// active recording (batch or live dictation) and stops in-flight
    /// assistant playback. Idempotent — no-op when nothing is active.
    /// On Wayland the daemon already grabs the configured cancel key
    /// (default `Escape`) through the portal while a recording is
    /// running; this CLI verb is the fallback for environments where
    /// the portal isn't available, and for scripted invocations.
    Cancel,
    /// Record once from the mic, transcribe, inject, exit.
    ///
    /// Captures audio until silence, Ctrl-C, or the `--max-seconds`
    /// timeout, then runs the configured STT (and polish) and
    /// types the result into the focused window.
    Record {
        /// Print the cleaned text to stdout instead of typing it.
        #[arg(long)]
        no_inject: bool,
        /// Stop recording after this many seconds (0 = no limit).
        #[arg(long, default_value_t = 30)]
        max_seconds: u64,
        /// One-shot STT backend override (e.g. `local`, `groq`).
        #[arg(long)]
        stt: Option<String>,
        /// One-shot polish backend override (`none` to skip cleanup).
        #[arg(long)]
        polish: Option<String>,
        /// Use live streaming mode (requires the `interactive` feature).
        #[arg(long)]
        live: bool,
    },
    /// Transcribe a WAV file without touching the microphone.
    ///
    /// Accepts 16-bit PCM mono (any sample rate). Useful for testing
    /// API keys or batch-processing recordings.
    Transcribe {
        /// Path to a WAV file.
        path: std::path::PathBuf,
        /// Skip the polish step.
        #[arg(long)]
        no_polish: bool,
        /// One-shot STT backend override.
        #[arg(long)]
        stt: Option<String>,
        /// One-shot polish backend override.
        #[arg(long)]
        polish: Option<String>,
    },
    /// Re-type the last cleaned transcription.
    PasteLast,
    /// Voice-assistant push-to-talk control. Subcommands match the
    /// IPC contract used by the F8 hotkey: `press` starts audio
    /// capture, `release` runs the streaming pump. Use `fono cancel`
    /// to abort an in-flight reply (it covers both dictation and the
    /// assistant). Useful for end-to-end smoke tests and for
    /// scripted invocations.
    Assistant {
        #[command(subcommand)]
        action: AssistantCmd,
    },
    /// Browse the transcription history.
    History {
        /// Filter to entries containing this substring.
        #[arg(long)]
        search: Option<String>,
        /// Maximum number of entries to show.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Emit machine-readable JSON instead of plain text.
        #[arg(long)]
        json: bool,
        /// Show only the most recent entry with full STT/LLM detail.
        #[arg(long)]
        last: bool,
    },
    /// View or edit the configuration file.
    Config {
        #[command(subcommand)]
        action: ConfigCmd,
    },
    /// List, install, or remove local Whisper models.
    Models {
        #[command(subcommand)]
        action: ModelsCmd,
    },
    /// Re-run the first-run setup wizard.
    Setup,
    /// Print a diagnostic report (config, paths, providers, audio).
    Doctor {
        /// Follow the log file (like `tail -f`); colors preserved.
        #[arg(short = 'f', long = "follow")]
        follow: bool,
    },
    /// Measure how well vision models point at a button on a screenshot.
    ///
    /// Draws a page of 40 buttons, renders it with headless Chromium, asks
    /// each model where each button is and scores the answers. Sends the
    /// test page to each provider measured, and nothing from your screen.
    #[cfg(feature = "bench-point")]
    #[command(hide = true)]
    BenchPoint {
        /// Providers to measure, each with its catalogue vision model.
        #[arg(long, value_delimiter = ',', default_value = "openai,anthropic,gemini")]
        providers: Vec<String>,
        /// Measure this model instead, as provider=model. Repeatable.
        #[arg(long = "model")]
        models: Vec<String>,
        /// Long edge of each image size to try, in pixels.
        #[arg(long, value_delimiter = ',', default_value = "1280,1600")]
        sizes: Vec<u32>,
        /// How positions are asked for: on a 0 to 1000 scale, in image
        /// pixels, or both.
        #[arg(long, value_delimiter = ',', default_value = "scale,pixels")]
        coords: Vec<String>,
        /// Ask for the box around each button instead of a place on it.
        #[arg(long)]
        boxes: bool,
        /// Questions in flight at once, per model.
        #[arg(long, default_value_t = 4)]
        concurrency: usize,
        /// Ask about only this many buttons of each width.
        #[arg(long)]
        limit: Option<usize>,
        /// Write the page and its images and stop, sending nothing.
        #[arg(long)]
        page_only: bool,
        /// Where to write the page, images and results.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
    /// Measure whether spoken commands actually work, against this home.
    ///
    /// Says each fixture out loud, in text, through exactly the path a real
    /// spoken command takes, then checks the house rather than the model's
    /// account of it. Devices are chosen from whatever this home has, so no
    /// setup is needed and no device name is ever written down. Every case
    /// puts back what it moved.
    ///
    /// Hidden: it commands real devices, so it should be found on purpose.
    #[cfg(feature = "bench-actions")]
    #[command(hide = true)]
    BenchActions {
        /// Fixture files to run. Defaults to the committed suite.
        fixtures: Vec<std::path::PathBuf>,
        /// Languages to say each command in.
        #[arg(long, value_delimiter = ',', default_value = "en")]
        languages: Vec<String>,
        /// Run each case this many times, to tell a real failure from a
        /// coin toss.
        #[arg(long, default_value_t = 1)]
        repeats: u32,
        /// Print what would be said, and to which device, and touch nothing.
        #[arg(long)]
        dry_run: bool,
        /// Skip anything that would make noise.
        #[arg(long)]
        quiet_hours: bool,
        /// Only run cases whose name contains this.
        #[arg(long)]
        only: Option<String>,
        /// Use a different assistant backend, without changing your config.
        #[arg(long)]
        backend: Option<String>,
        /// Use a different model, without changing your config.
        #[arg(long)]
        model: Option<String>,
        /// List every device the home reports, and stop.
        ///
        /// Use this to write a fixture that names one particular device.
        #[arg(long)]
        show_house: bool,
        /// Do not record a trace of each turn.
        ///
        /// Tracing is on by default: without it a failure is a verdict with
        /// no explanation, and the run has to be repeated to learn anything.
        /// Traces stay in the results directory, which is outside the
        /// repository — but a trace holds everything the model was shown and
        /// said, including every device name in your home, so treat one as
        /// private.
        #[arg(long)]
        no_trace: bool,
        /// Where to write the results.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
    /// Type literal text to verify the inject + clipboard pipeline.
    ///
    /// Bypasses audio, STT, and LLM. Use this to confirm text can
    /// actually reach your focused window or the clipboard.
    TestInject {
        /// Text to inject and copy to clipboard.
        text: String,
        /// Skip key-injection (only copy to clipboard).
        #[arg(long)]
        no_inject: bool,
        /// Skip clipboard copy (only key-injection).
        #[arg(long)]
        no_clipboard: bool,
    },
    /// Open the live-dictation overlay for a few seconds (smoke test).
    ///
    /// Verifies the `interactive` feature was compiled in and that
    /// winit/softbuffer can paint on this compositor.
    TestOverlay,
    /// Probe hardware and recommend a local-model tier.
    Hwprobe {
        /// Emit machine-readable JSON instead of the text report.
        #[arg(long)]
        json: bool,
    },
    /// Switch the active STT / polish backend (no daemon restart needed).
    Use {
        #[command(subcommand)]
        action: UseCmd,
    },
    /// Manage API keys in `~/.config/fono/secrets.toml`.
    Keys {
        #[command(subcommand)]
        action: KeysCmd,
    },
    /// Manage the local server: inbound API keys that authenticate
    /// callers to the LLM/STT/TTS API and the web settings page.
    Server {
        #[command(subcommand)]
        action: ServerCmd,
    },
    /// Manage enrolled speakers for local voice biometrics.
    ///
    /// Speaker verification is a private, on-device "who is speaking"
    /// gate (off by default; enable with `[speaker].enabled = true`).
    /// Voice prints live in `speakers.sqlite` (mode 0600) and never
    /// leave the machine. This is identification plus a convenience
    /// gate — not authentication — so fail-deadly actions always need a
    /// second factor outside the voice channel.
    Speaker {
        #[command(subcommand)]
        action: SpeakerCmd,
    },
    /// Turn coding agents on and off for the assistant, and check that one
    /// works. The assistant hands an agent work over ACP when asked, and
    /// says the result aloud when the agent is done.
    Agent {
        #[command(subcommand)]
        action: crate::agent_cli::AgentCmd,
    },
    /// Manage the personal vocabulary (`~/.config/fono/vocabulary.toml`).
    ///
    /// Deterministic transcript corrections: teach Fono once that a
    /// mishearing (e.g. "phono") should always be written as the
    /// canonical spelling ("Fono"). Applied to every dictation, with
    /// any STT engine, polish on or off. Changes take effect on the
    /// next dictation — no daemon restart needed.
    Vocabulary {
        #[command(subcommand)]
        action: VocabularyCmd,
    },
    /// Print shell completions (bash, zsh, fish, powershell, elvish).
    Completions {
        /// Target shell.
        #[arg(value_enum)]
        shell: Shell,
    },
    /// List LAN STT servers discovered via mDNS.
    ///
    /// Reads the running daemon's live registry — if no daemon is
    /// running, no peers are listed.
    Discover {
        /// Emit machine-readable JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Check for a newer release and self-update in place.
    ///
    /// The daemon also checks automatically in the background when
    /// `[update] auto_check` is enabled (the default).
    Update {
        /// Only check; do not download. Exits 0 if up-to-date, 1 if not.
        #[arg(long)]
        check: bool,
        /// Skip the confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
        /// Resolve and verify, but do not replace the running binary.
        #[arg(long)]
        dry_run: bool,
        /// Release channel: `stable` or `prerelease`.
        #[arg(long, default_value = "stable")]
        channel: String,
        /// Do not re-exec into the new binary after updating.
        #[arg(long)]
        no_restart: bool,
        /// Override the install directory (e.g. `/usr/local/bin`).
        #[arg(long)]
        bin_dir: Option<std::path::PathBuf>,
    },
    /// Install fono system-wide. Requires root.
    ///
    /// Default (auto-detect): inspects the host for an active
    /// graphical session (loginctl / display-manager unit / X11 or
    /// Wayland socket / `systemctl get-default`). On a headless box
    /// the systemd-unit lane is picked automatically; otherwise the
    /// desktop lane runs.
    ///
    /// With `--server`: binary, hardened systemd unit (running as a
    /// dedicated `fono` user), and shell completions. The unit is
    /// enabled and started immediately.
    ///
    /// With `--desktop`: binary, menu entry, XDG autostart entry,
    /// icon, and shell completions. Forces the desktop lane even on
    /// hosts that look headless.
    Install {
        /// Force headless server mode (systemd unit, no desktop entries).
        #[arg(long, conflicts_with = "desktop")]
        server: bool,
        /// Force desktop mode (menu + autostart + icon, no systemd unit).
        #[arg(long)]
        desktop: bool,
        /// Print what would be done without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Uninstall fono. Reverses a previous `fono install`.
    ///
    /// Removes every system path the installer wrote (binary, desktop
    /// entries, icon, systemd unit, completions) and — in desktop mode
    /// — also wipes the per-user `~/.cache/fono` (model weights,
    /// downloaded archives, hwcheck JSON), which is fully reproducible
    /// on next `fono setup`. User data under `~/.config/fono` and
    /// `~/.local/share/fono` is never touched.
    Uninstall {
        /// Print what would be done without removing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Speak text through the configured TTS backend.
    ///
    /// The text comes from the command line, or from stdin when none is
    /// given. It is split into sentences and stripped of markdown (code
    /// blocks, bold/em, headings, links) before it is spoken.
    ///
    /// Examples:
    ///   `fono speak "Haideți la masă" --lang ro`
    ///   `fono speak "Dinner is ready" --voice "female 1" --out dinner.wav`
    ///   `echo "Hello there. This is sentence two." | fono speak`
    ///
    /// Pipe from a coding agent: `forge | fono speak stream`
    #[command(args_conflicts_with_subcommands = true, verbatim_doc_comment)]
    Speak {
        #[command(subcommand)]
        action: Option<SpeakCmd>,
        /// The text to speak. Several words need no quotes. Omit it to
        /// read stdin.
        text: Vec<String>,
        #[command(flatten)]
        opts: SpeakOpts,
    },
    /// Read notification content from stdin, summarize it into 1-2 spoken
    /// sentences via the configured assistant backend, and speak the summary
    /// through the configured TTS backend (unless `--silent`).
    ///
    /// The raw input (chat message, log dump, alert) is summarized, never
    /// read aloud verbatim. By default stdin is treated as raw text; with
    /// `--json`, stdin is parsed as the same JSON payload accepted by the
    /// `fono.summarize` MCP tool.
    ///
    /// Example: `echo "Mihai: staging deploy fails after migration" | fono summarize --sender Mihai`
    Summarize {
        /// Parse stdin as a JSON payload (same schema as the
        /// `fono.summarize` MCP tool) instead of raw text.
        #[arg(long)]
        json: bool,
        /// Sender display name attached to the notification.
        #[arg(long)]
        sender: Option<String>,
        /// Chat / channel name attached to the notification.
        #[arg(long)]
        chat: Option<String>,
        /// Originating application label (e.g. `chat-cli`).
        #[arg(long)]
        source: Option<String>,
        /// Extra instructions appended to the summarization prompt.
        #[arg(long)]
        instructions: Option<String>,
        /// TTS voice override (backend-specific).
        #[arg(long)]
        voice: Option<String>,
        /// Print the summary to stdout and skip TTS playback.
        #[arg(long)]
        silent: bool,
    },
    /// Manage per-program TTS voices: list the active backend's voice
    /// palette, pin a program to a voice, set a gender preference, or
    /// preview a voice.
    ///
    /// Voices are addressed by positional gendered labels ("Female 1",
    /// "Male 2") so you never touch the cryptic backend-specific ids.
    /// Example: `fono voices set chat-cli "male 1"`
    Voices {
        #[command(subcommand)]
        action: VoicesCmd,
    },
    /// Run Fono as an MCP (Model Context Protocol) server over stdio.
    ///
    /// Exposes voice tools: `fono.speak`, `fono.listen`, `fono.confirm`,
    /// `fono.screen` and `fono.summarize`. The server is enabled by default;
    /// `fono use mcp-server off` silences every agent, including sessions
    /// that are already running. Only stdio transport is available.
    Mcp {
        #[command(subcommand)]
        action: McpCmd,
    },
    /// One-command setup: enable the MCP server, add Fono to the agent's
    /// own config file, and inject the shared voice-mode preset — all
    /// idempotent. The daemon does the first two by itself for every agent
    /// it finds; use this to redo them or to add the preset to a project.
    ///
    /// Example: `fono agent-setup forge`
    ///
    /// Use `--list` to print all known agents without configuring any.
    AgentSetup {
        /// Agent name (e.g. `forge`, `claude-code`, `codex`).
        /// Omit when using `--list`.
        #[arg(conflicts_with = "list")]
        agent: Option<String>,
        /// Project directory for preset-file injection (AGENTS.md etc.).
        /// Defaults to the current directory.
        #[arg(long, default_value = ".")]
        project_dir: std::path::PathBuf,
        /// Print what would be done without writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Print all registered agents and exit.
        #[arg(long)]
        list: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum UseCmd {
    /// Switch the active STT backend.
    Stt {
        /// local | groq | openai | deepgram | gemini | elevenlabs | speechmatics | cartesia | openrouter | wyoming
        backend: String,
        /// Address of the Wyoming server, for `wyoming`: `tcp://host:10300`,
        /// `host:port` or `host`.
        #[arg(long)]
        uri: Option<String>,
    },
    /// Switch the active polish backend.
    Polish {
        /// none | local | cerebras | groq | openai | anthropic | openrouter | ollama | gemini
        backend: String,
    },
    /// Switch the active voice-assistant chat backend. Independent of
    /// the polish pipeline (`fono use polish`).
    Assistant {
        /// none | local | cerebras | groq | openai | anthropic | openrouter
        backend: String,
    },
    /// Switch the active TTS backend (assistant audio replies).
    Tts {
        /// none | wyoming | piper | openai
        backend: String,
        /// Optional Wyoming server URI when `backend = wyoming`,
        /// e.g. `tcp://localhost:10200`.
        #[arg(long)]
        uri: Option<String>,
    },
    /// Switch STT + LLM to a paired cloud preset.
    Cloud {
        /// groq | gemini | cerebras | openai | anthropic | openrouter | deepgram | elevenlabs | speechmatics | cartesia
        provider: String,
    },
    /// Switch the text-injection backend. On GNOME-Wayland Fono
    /// defaults to `clipboard` to avoid GNOME's "Allow input emulation"
    /// permission dialog; users who want one-key paste can opt in to
    /// `xdotool` (which will trigger that GNOME prompt the first time
    /// it types). Every other session keeps its session-appropriate
    /// auto-detected backend unless overridden here.
    Inject {
        /// auto | clipboard | xdotool | wtype | ydotool | xtest | none
        backend: String,
    },
    /// Switch to local STT (whisper) and disable polish.
    Local,
    /// Print the active STT/LLM and the running daemon's view.
    Show,
    /// Enable or disable the MCP server (sets `[mcp.server].enabled`).
    ///
    /// When enabled, `fono mcp serve` exposes `fono.speak`,
    /// `fono.listen`, and `fono.confirm` over stdio for MCP-capable
    /// coding agents.
    McpServer {
        /// `on` to enable, `off` to disable.
        state: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum KeysCmd {
    /// List all API keys (values are masked).
    List,
    /// Add or replace an API key (prompts on stdin if `--value` is omitted).
    Add {
        /// Key name, e.g. `GROQ_API_KEY`.
        name: String,
        /// Inline value (prefer the interactive prompt for safety).
        #[arg(long)]
        value: Option<String>,
    },
    /// Read a key from standard input, recognise its provider, save it and
    /// switch Fono to that provider, as pasting it on the welcome page does.
    Connect,
    /// Remove a key from secrets.toml.
    Remove {
        /// Key name to remove.
        name: String,
    },
    /// Show which provider keys are configured.
    Check,
}

#[derive(Debug, Subcommand)]
pub enum ServerCmd {
    /// Manage inbound API keys (guard the LLM/STT/TTS API and web UI).
    Keys {
        #[command(subcommand)]
        action: ServerKeysCmd,
    },
}

#[derive(Debug, Subcommand)]
pub enum ServerKeysCmd {
    /// List inbound API keys (secrets are masked; usage is per month).
    List,
    /// Create a new key and print its secret exactly once.
    Create {
        /// Human-readable name, e.g. `laptop` or `home-assistant`.
        name: String,
        /// Optional expiry, days from now (omit for a key that never expires).
        #[arg(long)]
        expires_in_days: Option<i64>,
    },
    /// Rename an existing key by id.
    Rename {
        /// Numeric key id (see `fono server keys list`).
        id: i64,
        /// New name.
        name: String,
    },
    /// Set or clear a key's expiry by id.
    Expire {
        /// Numeric key id.
        id: i64,
        /// Days from now until expiry. Use `--never` to clear it instead.
        #[arg(long, conflicts_with = "never")]
        in_days: Option<i64>,
        /// Clear any expiry so the key never expires.
        #[arg(long)]
        never: bool,
    },
    /// Revoke a key by id (keeps its usage history; disables the key).
    Revoke {
        /// Numeric key id.
        id: i64,
    },
    /// Permanently delete a key and its usage counters by id.
    Delete {
        /// Numeric key id.
        id: i64,
    },
}

#[derive(Debug, Subcommand)]
pub enum SpeakerCmd {
    /// List enrolled speakers (id, name, enrolled utterance count,
    /// last update, and whether calibration has been run).
    List,
    /// Rename an enrolled speaker by id.
    Rename {
        /// Numeric speaker id (see `fono speaker list`).
        id: i64,
        /// New name.
        name: String,
    },
    /// Remove an enrolled speaker by id (wipes all their voice prints).
    Remove {
        /// Numeric speaker id to remove.
        id: i64,
    },
    /// Run "test my voice" from the terminal: score held-out WAV clips against
    /// the speaker's enrolled profile and the shipped impostor cohort, then
    /// print the self error-rate, recommended thresholds, and embed latency.
    ///
    /// Clips must be 16-bit PCM WAV; non-16 kHz files are resampled. The
    /// resulting calibration is saved so `threshold = "auto"` can use it —
    /// exactly like the web Speakers page.
    Test {
        /// Numeric speaker id (see `fono speaker list`).
        id: i64,
        /// One or more held-out WAV files (recordings NOT used for enrollment).
        #[arg(required = true)]
        clips: Vec<std::path::PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum VocabularyCmd {
    /// List all vocabulary entries.
    List,
    /// Add a correction: `fono vocabulary add phono Fono`.
    ///
    /// If an entry for the same canonical spelling already exists, the
    /// mishearing is appended to it. Multi-word mishearings are fine
    /// (quote them: `fono vocabulary add "phone oh" Fono`).
    Add {
        /// The mishearing as STT writes it (case-insensitive).
        wrong: String,
        /// The canonical spelling to emit instead.
        right: String,
    },
    /// Remove a mishearing: `fono vocabulary remove phono`.
    Remove {
        /// The mishearing to remove (case-insensitive).
        wrong: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigCmd {
    /// Open the config file in `$EDITOR` (defaults to `nano`).
    Edit,
    /// Print the current configuration to stdout.
    Show,
    /// Print the path to the config file.
    Path,
    /// Open the browser settings page (enables `[server.web]` if needed).
    ///
    /// Persists `server.web.enabled = true`, then opens the page when
    /// the daemon's listener is up. If the daemon isn't running (or
    /// predates the setting), start/restart it first — or use the
    /// tray's "Settings…" entry, which starts the listener on demand.
    Web,
    /// Let the assistant control Home Assistant through its MCP server.
    ///
    /// Adds a "Home Assistant" tool server at `url` and turns tools on.
    /// The access token comes from `HOME_ASSISTANT_TOKEN` in secrets.toml
    /// or the environment. Does nothing when a server with this address is
    /// already set up.
    HomeAssistant {
        /// MCP address, e.g. `http://homeassistant.local:8123/api/mcp`.
        url: String,
    },
    /// Set the languages Fono listens and speaks in.
    ///
    /// Give them as a list (`ro,en`), or read them from Home Assistant:
    /// its own language and the language of each voice assistant, the
    /// preferred one first, with English added last. The access token comes
    /// from `HOME_ASSISTANT_TOKEN`.
    Languages {
        /// Languages in order of preference, e.g. `ro,en`.
        #[arg(required_unless_present = "from_home_assistant")]
        languages: Option<String>,
        /// Home Assistant's websocket address, e.g.
        /// `ws://homeassistant.local:8123/api/websocket`.
        #[arg(long, value_name = "URL", conflicts_with = "languages")]
        from_home_assistant: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum AssistantCmd {
    /// Start assistant audio capture. Mirrors holding F8.
    Press,
    /// Start capture, or end it and run the reply if it is running.
    /// Mirrors a tap of F8; desktop shortcuts that run one command per
    /// key press bind this.
    Toggle,
    /// End capture and run the streaming reply (STT → chat → TTS).
    /// Mirrors releasing F8.
    Release,
}

#[derive(Debug, Subcommand)]
pub enum ModelsCmd {
    /// List available Whisper models and which are installed.
    List,
    /// Download and install a Whisper model (e.g. `small`, `large-v3-turbo`).
    Install {
        /// Model name (see `fono models list`).
        name: String,
        /// Quantization to install. `auto` (default) picks the
        /// registry default for the model. Use `fp16`, `q5_1`, or
        /// `q8_0` to pin a specific variant.
        #[arg(long, default_value = "auto")]
        quantization: String,
    },
    /// Remove a previously installed Whisper model. Removes every
    /// quantization variant of the named model.
    Remove {
        /// Model name to remove.
        name: String,
    },
    /// Verify the integrity of installed models.
    Verify,
}

/// Options shared by `fono speak` and `fono speak stream`.
#[derive(Debug, clap::Args)]
pub struct SpeakOpts {
    /// Write synthesised audio to this WAV file (or directory) instead
    /// of playing it. A directory (or a path ending in `/`) writes one
    /// `NNN.wav` per sentence; otherwise the whole input is written as
    /// a single WAV.
    #[arg(long)]
    pub out: Option<std::path::PathBuf>,
    /// Voice override for this run: a palette label ("female 1"),
    /// "auto", or a raw backend voice id. Defaults to the configured
    /// voice when omitted.
    #[arg(long)]
    pub voice: Option<String>,
    /// Language of the text, as a code such as `ro` or `en-GB`. Cloud
    /// voices that are tied to one language use it to pick a voice for
    /// that language. Omit it to let the backend decide.
    #[arg(long)]
    pub lang: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum SpeakCmd {
    /// Read text from stdin and synthesise it through the configured TTS
    /// backend — playing it, or (with `--out`) writing it to a WAV file.
    ///
    /// Segments input into sentences and strips markdown formatting.
    /// Useful standalone as a pipe: `echo "Hello. World." | fono speak stream`
    ///
    /// With `--out`, audio is written instead of played: a file path
    /// concatenates the whole input into one WAV; an existing directory
    /// (or a path ending in `/`) writes one numbered `NNN.wav` per
    /// sentence. `--voice` overrides the voice for this run.
    ///
    /// Examples:
    ///   `echo "house" | fono speak stream --voice "female 1" --out house.wav`
    ///   `cat notes.txt | fono speak stream --out clips/`
    Stream {
        #[command(flatten)]
        opts: SpeakOpts,
    },
}

#[derive(Debug, Subcommand)]
pub enum McpCmd {
    /// Start an MCP server over stdio. Exposes `fono.speak`,
    /// `fono.listen`, and `fono.confirm` tools for any MCP-capable
    /// coding agent. Exits when stdin closes.
    Serve {
        /// The coding agent this server is started for, as named in
        /// `fono agent-setup --list`. Selects that agent's voice setting
        /// (two-way, one-way or muted). Fono writes this flag into the
        /// agent's config itself.
        #[arg(long)]
        agent: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum VoicesCmd {
    /// List the active TTS backend's voice palette (positional gendered
    /// labels with the intrinsic voice name beside each), the current
    /// per-program pins, and the gender preference.
    ///
    /// With `--all`, `--lang` or `--gender`, list every voice the backend
    /// offers instead, with its name, gender, language and id:
    ///   `fono voices list --lang ro --gender female`
    #[command(verbatim_doc_comment)]
    List {
        /// List every voice the backend offers, not only the palette.
        #[arg(long)]
        all: bool,
        /// Only voices for this language, as a code such as `ro` or `en-GB`.
        #[arg(long)]
        lang: Option<String>,
        /// Only voices of this gender: `male`, `female` or `neutral`.
        #[arg(long)]
        gender: Option<String>,
        /// Print the full list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pin a program to a voice. PROGRAM is the MCP `clientInfo.name` or
    /// the notification `source_app`; LABEL is a palette label
    /// ("female 1"), the literal "auto", a voice name ("Ioana"), or a raw
    /// backend voice id.
    Set {
        /// Program identity (MCP client name or notification source_app).
        program: String,
        /// Palette label ("male 1"), "auto", or a raw backend voice id.
        label: String,
    },
    /// Remove a program's voice pin (it reverts to automatic assignment).
    Unset {
        /// Program identity to clear.
        program: String,
    },
    /// Set the global gender preference that filters automatic
    /// assignment: `male`, `female`, or `any` (clears the preference).
    Gender {
        /// One of `male`, `female`, `any`.
        gender: String,
    },
    /// Speak a short sample through a voice so you can hear it before
    /// pinning. LABEL is a palette label, a voice name or a raw backend id.
    Preview {
        /// Palette label ("female 1") or a raw backend voice id.
        label: String,
    },
    /// Probe the active cloud backend's live voice catalogue and cache a
    /// refreshed, gender-labelled palette (capped to a short list). Safe
    /// to run anytime: on any failure the current palette is left intact.
    Discover {
        /// Emit the discovered palette as JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
}

#[allow(clippy::large_stack_frames, clippy::too_many_lines, clippy::cognitive_complexity)]
pub async fn run(cli: Cli) -> Result<()> {
    let paths = Paths::resolve().context("resolve XDG paths")?;
    paths.ensure()?;

    // Implicit first-run wizard: if there's no config and the user didn't
    // explicitly pick a non-interactive subcommand, enter the wizard.
    let needs_wizard = !paths.config_file().exists();

    match cli.cmd {
        None => {
            // Windows: a download started by double click installs itself
            // and hands over to the installed copy. Failing to install
            // is not a reason not to run.
            match crate::install::adopt_on_launch() {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(e) => tracing::warn!("could not install this copy of Fono: {e:#}"),
            }
            // Fono already runs: a click on its shortcut or icon opens the
            // settings page, as a second launch of a desktop app brings the
            // running one forward, instead of a "failed to start" error.
            if !needs_wizard && crate::is_graphical_session() {
                let sockets = paths.client_ipc_socket_candidates();
                let ask = fono_ipc::request_any(&sockets, &Request::OpenSettings);
                let answered = tokio::time::timeout(std::time::Duration::from_secs(2), ask).await;
                if matches!(answered, Ok(Ok(fono_ipc::Response::Ok))) {
                    tracing::info!("fono is already running; opened its settings page");
                    return Ok(());
                }
            }
            if needs_wizard {
                // The interactive wizard requires a TTY (`dialoguer` reads
                // arrow keys / "yes" prompts straight from stdin and aborts
                // with `IO error: not a terminal` otherwise). Under systemd,
                // SSH-without-pty, Docker, or any other non-interactive
                // launch we'd otherwise crash-loop on first run. Detect
                // that case and seed a sensible default config instead so
                // the daemon can come up; the user can re-run the wizard
                // interactively later (`fono setup`) or hand-edit
                // `~/.config/fono/config.toml`.
                use std::io::IsTerminal;
                if std::io::stdin().is_terminal() {
                    wizard::run(&paths).await?;
                } else {
                    let cfg_path = paths.config_file();
                    Config::default().save(&cfg_path).with_context(|| {
                        format!("write default config to {}", cfg_path.display())
                    })?;
                    eprintln!(
                        "fono: no interactive terminal detected; wrote default config to {}",
                        cfg_path.display()
                    );
                    eprintln!(
                        "fono: re-run `fono setup` from a terminal to configure STT/polish backends."
                    );
                    // Started from the app menu: the daemon offers the
                    // welcome screen in the browser instead of the wizard.
                    crate::welcome::request_welcome();
                }
            }
            // Startup-failure notification (issue #8): on autostart
            // via systemd --user, a failed daemon boot only writes
            // to the journal. Surface it as a desktop notification
            // so the user notices. This is *outside* the
            // critical_notify session cap because no session has
            // started yet — it's a one-shot at-most-one popup by
            // construction (the daemon either starts or it doesn't).
            let result = daemon::run(&paths, cli.verbosity()).await;
            if let Err(e) = &result {
                fono_core::notify::send(
                    "Fono — daemon failed to start",
                    &format!(
                        "{e:#}. Check `journalctl --user -u fono` and run \
                         `fono doctor` for diagnostics."
                    ),
                    "dialog-error",
                    10_000,
                    fono_core::notify::Urgency::Critical,
                );
            }
            result
        }
        Some(Cmd::Setup) => Box::pin(wizard::run(&paths)).await,
        Some(Cmd::Toggle) => ipc_simple(&paths, Request::Toggle).await,
        Some(Cmd::Cancel) => ipc_simple(&paths, Request::Cancel).await,
        Some(Cmd::PasteLast) => ipc_simple(&paths, Request::PasteLast).await,
        Some(Cmd::Assistant { action }) => {
            let req = match action {
                AssistantCmd::Press => Request::AssistantHoldPress,
                AssistantCmd::Release => Request::AssistantHoldRelease,
                AssistantCmd::Toggle => Request::AssistantToggle,
            };
            ipc_simple(&paths, req).await
        }
        Some(Cmd::Doctor { follow }) => {
            let report = doctor::report(&paths).await?;
            println!("{report}");
            if follow {
                doctor::follow_log(&paths).await?;
            }
            Ok(())
        }
        #[cfg(feature = "bench-point")]
        Some(Cmd::BenchPoint {
            providers,
            models,
            sizes,
            coords,
            boxes,
            concurrency,
            limit,
            page_only,
            out,
        }) => {
            let coords = coords
                .iter()
                .map(|c| {
                    crate::bench_point::Coords::parse(c)
                        .ok_or_else(|| anyhow::anyhow!("`{c}` is not `scale` or `pixels`"))
                })
                .collect::<Result<Vec<_>>>()?;
            let args = crate::bench_point::Args {
                providers,
                models,
                sizes,
                coords,
                boxes,
                concurrency,
                limit,
                page_only,
                out,
            };
            crate::bench_point::run(&paths, &args).await
        }
        #[cfg(feature = "bench-actions")]
        Some(Cmd::BenchActions {
            fixtures,
            languages,
            repeats,
            dry_run,
            quiet_hours,
            only,
            backend,
            model,
            show_house,
            no_trace,
            out,
        }) => {
            let config = Config::load(&paths.config_file()).unwrap_or_default();
            let args = crate::bench_actions::Args {
                fixtures,
                languages,
                repeats,
                dry_run,
                quiet_hours,
                only,
                backend,
                model,
                show_house,
                trace: !no_trace,
                out,
            };
            crate::bench_actions::run(config, &paths, &args).await
        }
        Some(Cmd::TestInject { text, no_inject, no_clipboard }) => {
            test_inject_cmd(&text, no_inject, no_clipboard);
            Ok(())
        }
        Some(Cmd::Hwprobe { json }) => {
            hwprobe_cmd(&paths, json);
            Ok(())
        }
        Some(Cmd::Use { action }) => use_cmd(&paths, action).await,
        Some(Cmd::Keys { action }) => keys_cmd(&paths, action).await,
        Some(Cmd::Server { action }) => server_cmd(&paths, action).await,
        Some(Cmd::Speaker { action }) => speaker_cmd(&paths, action).await,
        Some(Cmd::Agent { action }) => crate::agent_cli::run(&paths, action).await,
        Some(Cmd::Vocabulary { action }) => vocabulary_cmd(&paths, action),
        Some(Cmd::TestOverlay) => {
            test_overlay_cmd();
            Ok(())
        }
        Some(Cmd::Record { no_inject, max_seconds, stt, polish, live }) => {
            record_cmd(&paths, no_inject, max_seconds, stt.as_deref(), polish.as_deref(), live)
                .await
        }
        Some(Cmd::Transcribe { path, no_polish, stt, polish }) => {
            transcribe_cmd(&paths, &path, no_polish, stt.as_deref(), polish.as_deref()).await
        }
        Some(Cmd::History { search, limit, json, last }) => {
            history_cmd(&paths, search.as_deref(), limit, json, last)
        }
        Some(Cmd::Config { action }) => config_cmd(&paths, action).await,
        Some(Cmd::Models { action }) => models_cmd(&paths, action).await,
        Some(Cmd::Completions { shell }) => {
            let mut cmd = Cli::command();
            clap_complete::generate(shell, &mut cmd, "fono", &mut std::io::stdout());
            Ok(())
        }
        Some(Cmd::Discover { json }) => discover_cmd(&paths, json).await,
        Some(Cmd::Update { check, yes, dry_run, channel, no_restart, bin_dir }) => {
            update_cmd(check, yes, dry_run, &channel, no_restart, bin_dir).await
        }
        Some(Cmd::Install { server, desktop, dry_run }) => {
            let mode = if server {
                crate::install::InstallModeArg::Server
            } else if desktop {
                crate::install::InstallModeArg::Desktop
            } else {
                crate::install::InstallModeArg::Auto
            };
            crate::install::run_install(mode, dry_run)
        }
        Some(Cmd::Uninstall { dry_run }) => crate::install::run_uninstall(dry_run),
        Some(Cmd::Speak { action, text, opts }) => {
            let (text, opts) = match action {
                Some(SpeakCmd::Stream { opts }) => (None, opts),
                None => ((!text.is_empty()).then(|| text.join(" ")), opts),
            };
            crate::speak_stream::run(&paths, text, opts.out, opts.voice, opts.lang).await
        }
        Some(Cmd::Summarize { json, sender, chat, source, instructions, voice, silent }) => {
            summarize_cmd(&paths, json, sender, chat, source, instructions, voice, silent).await
        }
        Some(Cmd::Voices { action }) => voices_cmd(&paths, action).await,
        Some(Cmd::Mcp { action }) => match action {
            McpCmd::Serve { agent } => {
                let cfg = fono_core::Config::load(&paths.config_file())?;
                // Re-read `[mcp]` on every tool call, so the tray's voice
                // settings reach this already-running server. An unreadable
                // file falls back to what was loaded at startup.
                let (config_file, startup_mcp) = (paths.config_file(), cfg.mcp.clone());
                let live_mcp: fono_mcp_server::LiveMcp = std::sync::Arc::new(move || {
                    fono_core::Config::load(&config_file)
                        .map_or_else(|_| startup_mcp.clone(), |c| c.mcp)
                });
                let secrets = fono_core::Secrets::load(&paths.secrets_file()).unwrap_or_default();
                let ctx = fono_mcp_server::McpContext {
                    cfg,
                    secrets,
                    whisper_models_dir: paths.whisper_models_dir(),
                    polish_models_dir: paths.polish_models_dir(),
                    polish_classifier_cache: fono_mcp_server::McpContext::new_classifier_cache(),
                    daemon_ipc_candidates: paths.client_ipc_socket_candidates(),
                    client_identity: fono_mcp_server::McpContext::new_client_identity(),
                    agent,
                    live_mcp,
                };
                let registry = fono_mcp_server::ToolRegistry::default_with_context(&ctx);
                let transport = fono_mcp_server::StdioTransport::new();
                let mut server = fono_mcp_server::McpServer::new(Box::new(transport), registry)
                    .with_instructions(agent_setup::VOICE_PRESET);
                server.run().await
            }
        },
        Some(Cmd::AgentSetup { agent, project_dir, dry_run, list }) => {
            agent_setup::run(agent.as_deref(), &project_dir, dry_run, list, &paths).await
        }
    }
}

async fn ipc_simple(paths: &Paths, req: Request) -> Result<()> {
    match fono_ipc::request_any(&paths.client_ipc_socket_candidates(), &req).await {
        Ok(Response::Ok) => Ok(()),
        Ok(Response::Text(t)) => {
            println!("{t}");
            Ok(())
        }
        Ok(Response::Discovered(_) | Response::SpeakOn(_)) => Ok(()),
        Ok(Response::Error(e)) => Err(anyhow::anyhow!(e)),
        Ok(Response::McpListenCancelled | Response::McpFloorBusy) => Ok(()),
        Err(e) => Err(e),
    }
}

/// `fono summarize` — read notification content from stdin,
/// summarize it via the configured `[assistant]` backend, and speak
/// (or, with `--silent`, only print) the 1-2 sentence summary.
///
/// Shares `fono_mcp_server::summarize` with the `fono.summarize`
/// MCP tool, so both transports produce identical summaries for
/// identical payloads by construction. Flag overrides (`--sender`,
/// `--chat`, `--source`, `--instructions`) apply in both raw and
/// `--json` modes, taking precedence over payload fields.
#[allow(clippy::too_many_arguments)]
async fn summarize_cmd(
    paths: &Paths,
    json: bool,
    sender: Option<String>,
    chat: Option<String>,
    source: Option<String>,
    instructions: Option<String>,
    voice: Option<String>,
    silent: bool,
) -> Result<()> {
    use std::io::Read;

    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).context("read stdin")?;
    if input.trim().is_empty() {
        anyhow::bail!(
            "no input on stdin — pipe the notification content, e.g. \
             `echo \"Mihai: build failed\" | fono summarize`"
        );
    }

    let mut payload = if json {
        serde_json::from_str::<fono_mcp_server::summarize::SummarizePayload>(&input)
            .context("parse stdin as `fono.summarize` JSON payload")?
    } else {
        fono_mcp_server::summarize::SummarizePayload { message_text: input, ..Default::default() }
    };
    if let Some(s) = sender {
        payload.sender_name = s;
    }
    if let Some(c) = chat {
        payload.chat_name = c;
    }
    if let Some(s) = source {
        payload.source_app = s;
    }
    if let Some(i) = instructions {
        payload.instructions = i;
    }

    let cfg = fono_core::Config::load(&paths.config_file())?;
    let secrets = fono_core::Secrets::load(&paths.secrets_file()).unwrap_or_default();

    let summary =
        fono_mcp_server::summarize::summarize(&cfg, &secrets, &paths.polish_models_dir(), &payload)
            .await?;

    println!("{summary}");
    if silent {
        return Ok(());
    }
    // Resolve the per-program voice from `source_app` (and the explicit
    // `--voice` override, which still wins) so a CLI-driven notifier
    // gets the same per-program voice the MCP tool would. Falls back to
    // the backend default when nothing matches.
    let program =
        if payload.source_app.trim().is_empty() { None } else { Some(payload.source_app.trim()) };
    let resolved =
        fono_mcp_server::voice_io::resolve_program_voice(&cfg, program, voice.as_deref());
    // `fono summarize` is typically driven headlessly by a notifier /
    // the `fono.summarize` MCP tool, so a failure on stderr is usually
    // invisible. Surface actionable TTS failures (key rejected, 402
    // paid-plan, network, missing key) as a desktop notification the
    // same way the daemon assistant path does, then still propagate the
    // error for the exit code / any attached terminal.
    let spoken = fono_mcp_server::voice_io::speak_text(
        &cfg,
        &secrets,
        &summary,
        resolved.as_deref(),
        &paths.client_ipc_socket_candidates(),
    )
    .await
    .map(|_| ());
    if let Err(e) = &spoken {
        let err_text = format!("{e:#}");
        let provider = fono_core::providers::tts_backend_str(&cfg.tts.backend);
        fono_core::critical_notify::notify_actionable(
            fono_core::critical_notify::Stage::Tts,
            provider,
            &err_text,
        );
    }
    spoken
}

/// `fono voices …` — inspect and manage per-program TTS voices.
///
/// All addressing is by positional gendered label ("Female 1", "Male 2")
/// against the **active** TTS backend's palette, so the user never deals
/// with cryptic backend-specific voice ids.
#[allow(clippy::too_many_lines)]
async fn voices_cmd(paths: &Paths, action: VoicesCmd) -> Result<()> {
    use fono_core::voice_palette::Gender;

    let path = paths.config_file();
    let mut cfg = Config::load(&path)?;
    let backend = fono_core::providers::tts_backend_str(&cfg.tts.backend);

    match action {
        VoicesCmd::List { all, lang, gender, json }
            if all || json || lang.is_some() || gender.is_some() =>
        {
            voices_list_all(paths, &cfg, backend, lang.as_deref(), gender.as_deref(), json).await
        }
        VoicesCmd::List { .. } => {
            // Lazy refresh: if discovery is enabled and the active cloud
            // backend's cache is missing or older than the staleness window,
            // do a short, bounded probe before listing. Fail-safe — any error
            // (or no key/descriptor) just falls through to the existing
            // curated / cached palette.
            maybe_refresh_for_list(paths, &cfg, backend).await;
            let palette = fono_mcp_server::voice_io::active_palette(&cfg);
            println!("Active TTS backend: {backend}");
            if palette.is_empty() {
                println!(
                    "\nNo curated voice palette for this backend — programs use the backend \
                     default voice."
                );
            } else {
                println!("\nVoice palette (address voices by the label on the left):");
                let catalog = fono_mcp_server::voice_io::voice_catalog(&cfg);
                for (label, voice) in palette.labelled() {
                    let name = catalog
                        .find(&voice.backend_id)
                        .filter(|v| v.name != voice.backend_id)
                        .map(|v| format!("  {}", v.name))
                        .unwrap_or_default();
                    println!("  {label:<10}  {}  [{}]{name}", voice.backend_id, voice.gender);
                }
                println!("\nEvery voice this backend offers: `fono voices list --all`.");
            }
            let pref = cfg.mcp.voice_gender.trim();
            println!(
                "\nGender preference: {}",
                if pref.is_empty() { "any (no preference)" } else { pref }
            );
            println!(
                "Automatic assignment: {}",
                if cfg.mcp.auto_assign_voices { "on" } else { "off" }
            );
            let catalog = fono_mcp_server::voice_io::voice_catalog(&cfg);
            let native = (cfg.mcp.auto_assign_voices && !palette.is_empty())
                .then(|| {
                    fono_mcp_server::voice_io::native_palette(&catalog, &cfg.general.languages)
                })
                .flatten();
            if let Some((lang, native)) = native {
                let names: Vec<&str> = native
                    .voices()
                    .iter()
                    .filter_map(|v| catalog.find(&v.backend_id).map(|i| i.name.as_str()))
                    .collect();
                println!(
                    "Automatic voices come from the {} voices for \"{lang}\": {}",
                    names.len(),
                    names.join(", ")
                );
            }
            if cfg.mcp.voices.is_empty() {
                println!("\nNo per-program pins. Unpinned programs get a stable automatic voice.");
            } else {
                println!("\nPer-program pins:");
                for (program, label) in &cfg.mcp.voices {
                    println!("  {program:<20}  {label}");
                }
            }
            Ok(())
        }
        VoicesCmd::Set { program, label } => {
            let program = program.trim().to_string();
            if program.is_empty() {
                anyhow::bail!("program name must not be empty");
            }
            let palette = fono_mcp_server::voice_io::active_palette(&cfg);
            let stored = if label.trim().eq_ignore_ascii_case("auto") {
                "auto".to_string()
            } else if let Some((gender, position)) = fono_core::voice_palette::parse_label(&label) {
                // Positional label: validate the slot exists on the active
                // backend and store a canonical, re-readable form.
                if palette.by_label(&label).is_none() {
                    anyhow::bail!(
                        "no voice {:?} on the {backend} backend — run `fono voices list` to see \
                         the available labels",
                        fono_core::voice_palette::positional_label(gender, position)
                    );
                }
                fono_core::voice_palette::positional_label(gender, position)
            } else {
                // A voice name or a raw backend id. A name is stored as
                // typed and resolved when speaking. Warn (don't fail) when
                // it is neither a known voice nor in the curated palette —
                // power users may pin an id the backend still accepts.
                let known = fono_mcp_server::voice_io::voice_catalog(&cfg).find(&label).is_some();
                if !known && !palette.is_empty() && palette.by_backend_id(label.trim()).is_none() {
                    eprintln!(
                        "warning: {:?} is not a label, a voice name or a known voice of the \
                         {backend} backend; pinning it as a raw backend id",
                        label.trim()
                    );
                }
                label.trim().to_string()
            };
            cfg.mcp.voices.insert(program.clone(), stored.clone());
            cfg.save(&path)?;
            println!("Pinned {program:?} → {stored:?} (backend: {backend}).");
            Ok(())
        }
        VoicesCmd::Unset { program } => {
            let program = program.trim();
            if cfg.mcp.voices.remove(program).is_some() {
                cfg.save(&path)?;
                println!("Removed pin for {program:?}; it now uses automatic assignment.");
            } else {
                println!("No pin for {program:?}; nothing to remove.");
            }
            Ok(())
        }
        VoicesCmd::Gender { gender } => {
            let g = gender.trim();
            if g.eq_ignore_ascii_case("any") || g.is_empty() {
                cfg.mcp.voice_gender.clear();
                cfg.save(&path)?;
                println!("Cleared gender preference (any).");
            } else {
                let parsed = Gender::parse(g).ok_or_else(|| {
                    anyhow::anyhow!("unknown gender {gender:?}; use male, female, or any")
                })?;
                cfg.mcp.voice_gender = parsed.as_str().to_string();
                cfg.save(&path)?;
                println!("Gender preference set to {}.", parsed.as_str());
            }
            Ok(())
        }
        VoicesCmd::Preview { label } => {
            let secrets = fono_core::Secrets::load(&paths.secrets_file()).unwrap_or_default();
            // Reuse the resolver so a positional label, "auto", or a raw id
            // all map exactly as they would at speak time.
            let resolved = fono_mcp_server::voice_io::resolve_program_voice(
                &cfg,
                Some("fono-voices-preview"),
                Some(label.trim()),
            );
            let sample = format!("This is the {} voice on the {backend} backend.", label.trim());
            println!(
                "Previewing {label:?} → {}",
                resolved.as_deref().unwrap_or("(backend default)")
            );
            fono_mcp_server::voice_io::speak_text(
                &cfg,
                &secrets,
                &sample,
                resolved.as_deref(),
                &paths.client_ipc_socket_candidates(),
            )
            .await
            .map(|_| ())
        }
        VoicesCmd::Discover { json } => {
            // Refresh the full voice list too, whatever its age.
            let secrets = fono_core::Secrets::load(&paths.secrets_file()).unwrap_or_default();
            let (catalog, refresh) =
                crate::voice_list::voices(&cfg, &secrets, &paths.cache_dir, backend, true).await;
            if !json && refresh == crate::voice_list::Refresh::Fetched {
                println!(
                    "Fetched {} {backend} voices (`fono voices list --all`).\n",
                    catalog.voices.len()
                );
            }
            voices_discover(paths, &cfg, backend, json).await
        }
    }
}

/// `fono voices list --all`: every voice the active backend offers,
/// narrowed by language and gender when asked.
async fn voices_list_all(
    paths: &Paths,
    cfg: &Config,
    backend: &str,
    lang: Option<&str>,
    gender: Option<&str>,
    json: bool,
) -> Result<()> {
    use crate::voice_list::Refresh;
    let gender =
        match gender.map(str::trim).filter(|g| !g.is_empty()) {
            None => None,
            Some(g) => Some(fono_core::voice_palette::Gender::parse(g).ok_or_else(|| {
                anyhow::anyhow!("unknown gender {g:?}; use male, female or neutral")
            })?),
        };
    let secrets = fono_core::Secrets::load(&paths.secrets_file()).unwrap_or_default();
    let (catalog, refresh) =
        crate::voice_list::voices(cfg, &secrets, &paths.cache_dir, backend, false).await;
    let voices = catalog.matching(lang, gender);
    if json {
        println!("{}", serde_json::to_string_pretty(&voices)?);
        return Ok(());
    }
    match &refresh {
        Refresh::NoKey => eprintln!(
            "No API key for {backend}, so its voice list could not be fetched; showing the \
             built-in voices."
        ),
        Refresh::Failed(e) => {
            eprintln!("Could not fetch the {backend} voice list ({e}); showing what is cached.");
        }
        _ => {}
    }
    if catalog.voices.is_empty() {
        println!("The {backend} backend has no voice list. Set `[tts].voice` to a voice id.");
        return Ok(());
    }
    if voices.is_empty() {
        println!("No {backend} voice matches. {} voices in total.", catalog.voices.len());
        return Ok(());
    }
    let name_w = voices.iter().map(|v| v.name.chars().count()).max().unwrap_or(4).clamp(4, 28);
    println!("{:<name_w$}  {:<7}  {:<5}  {:<38}  NOTE", "NAME", "GENDER", "LANG", "ID");
    for v in &voices {
        let langs = if v.languages.is_empty() { "any".to_string() } else { v.languages.join(",") };
        let name: String = v.name.chars().take(name_w).collect();
        println!("{name:<name_w$}  {:<7}  {langs:<5}  {:<38}  {}", v.gender, v.id, v.note);
    }
    println!(
        "\n{} of {} {backend} voices. Use one by name or id: `fono voices preview <name>`, \
         `fono speak --voice <name>`, or `[tts].voice`.",
        voices.len(),
        catalog.voices.len()
    );
    Ok(())
}

/// Outcome of a voice-discovery refresh attempt. Distinguishes the
/// non-error "nothing to do" cases (no descriptor / no key) from a successful
/// refresh so callers can tailor their messaging.
pub(crate) enum RefreshOutcome {
    /// The backend has no discovery descriptor (e.g. OpenAI's fixed voice set).
    NoDescriptor,
    /// No API key could be resolved for the backend.
    NoKey { key_ref: String },
    /// A fresh palette was discovered and written to the cache.
    Refreshed(fono_core::voice_discovery::DiscoveredVoices),
}

/// Lazy-refresh timeout for `fono voices list` — kept short so listing stays
/// responsive; a slow provider falls back to the curated / cached palette.
pub(crate) const LIST_REFRESH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

/// Probe the active cloud backend's live voice catalogue and persist a
/// refreshed palette. Shared by the explicit `fono voices discover` command,
/// the daemon-start background refresh, and the lazy `fono voices list`
/// refresh. Fail-safe: a missing descriptor or key returns a non-error
/// outcome; a failed probe returns `Err` and the caller keeps the existing
/// cache untouched.
pub(crate) async fn refresh_discovered_palette(
    paths: &Paths,
    cfg: &Config,
    backend: &str,
    timeout: std::time::Duration,
) -> Result<RefreshOutcome> {
    let Some(descriptor) = fono_core::provider_catalog::tts_discovery(backend) else {
        return Ok(RefreshOutcome::NoDescriptor);
    };
    // Resolve the API key the same way the TTS factory does: an explicit
    // `[tts.cloud].api_key_ref`, else the backend's canonical env var.
    let key_ref = cfg
        .tts
        .cloud
        .as_ref()
        .map(|c| c.api_key_ref.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| fono_core::providers::tts_key_env(&cfg.tts.backend).to_string());
    let secrets = fono_core::Secrets::load(&paths.secrets_file()).unwrap_or_default();
    let Some(key) = secrets.resolve(&key_ref) else {
        return Ok(RefreshOutcome::NoKey { key_ref });
    };
    let palette = fono_tts::discovery::discover_palette_capped(
        &descriptor,
        &key,
        fono_core::voice_discovery::MAX_DISCOVERED_VOICES,
        timeout,
    )
    .await?;
    let record = fono_core::voice_discovery::DiscoveredVoices::from_palette(
        backend,
        &palette,
        fono_core::voice_discovery::now_unix(),
    );
    record
        .save(&paths.cache_dir)
        .with_context(|| format!("save discovered-voices cache for {backend}"))?;
    Ok(RefreshOutcome::Refreshed(record))
}

/// Lazy refresh for `fono voices list`: probe the backend only when discovery
/// is enabled and the cache is missing or older than
/// [`DISCOVERY_MAX_AGE_SECS`](fono_core::voice_discovery::DISCOVERY_MAX_AGE_SECS).
/// Best-effort and quiet on the happy path; prints a one-line note while
/// refreshing and a one-line warning on failure, then lets the caller fall
/// back to the curated / cached palette.
async fn maybe_refresh_for_list(paths: &Paths, cfg: &Config, backend: &str) {
    if !cfg.tts.voice_discovery {
        return;
    }
    if fono_core::provider_catalog::tts_discovery(backend).is_none() {
        return; // backend has no discoverable catalogue (e.g. OpenAI)
    }
    // Only refresh when the cache is missing or stale; a fresh cache is used
    // as-is so listing stays instant.
    if let Some(cached) =
        fono_core::voice_discovery::DiscoveredVoices::load(&paths.cache_dir, backend)
    {
        if !cached.is_stale(
            fono_core::voice_discovery::now_unix(),
            fono_core::voice_discovery::DISCOVERY_MAX_AGE_SECS,
        ) {
            return;
        }
    }
    eprintln!("Refreshing {backend} voice list (cache missing or >24h old)…");
    match refresh_discovered_palette(paths, cfg, backend, LIST_REFRESH_TIMEOUT).await {
        Ok(RefreshOutcome::Refreshed(_)) => {}
        Ok(_) => {} // no key/descriptor: silently keep the existing palette
        Err(e) => eprintln!("voice-list refresh failed ({e:#}); showing the existing palette."),
    }
}

/// `fono voices discover` — probe the active cloud backend's live voice
/// catalogue and persist a refreshed palette. Fail-safe by design: a
/// backend with no discovery descriptor, a missing key, or a failed probe
/// all leave the existing (curated or last-discovered) palette untouched.
async fn voices_discover(paths: &Paths, cfg: &Config, backend: &str, json: bool) -> Result<()> {
    match refresh_discovered_palette(
        paths,
        cfg,
        backend,
        fono_tts::discovery::DEFAULT_DISCOVERY_TIMEOUT,
    )
    .await
    {
        Ok(RefreshOutcome::NoDescriptor) => {
            println!(
                "The {backend} backend has no discoverable voice list; it uses its curated \
                 palette. Nothing to do."
            );
            Ok(())
        }
        Ok(RefreshOutcome::NoKey { key_ref }) => {
            anyhow::bail!(
                "no API key for {backend} (looked up {key_ref:?} in secrets.toml / environment); \
                 run `fono keys add {key_ref}` first"
            );
        }
        Ok(RefreshOutcome::Refreshed(record)) => {
            let palette = record.to_palette();
            if json {
                println!("{}", serde_json::to_string_pretty(&record)?);
            } else {
                println!(
                    "Discovered {} voice(s) for {backend} (cached; address them by the label \
                     on the left):",
                    palette.voices().len()
                );
                for (label, voice) in palette.labelled() {
                    println!("  {label:<10}  {}  [{}]", voice.backend_id, voice.gender);
                }
                println!(
                    "\nThis palette is now active for {backend}. Re-run `fono voices discover` \
                     to refresh, or pin a program with `fono voices set`."
                );
            }
            Ok(())
        }
        Err(e) => {
            // Fail-safe: never touch the cache, never error out the user's
            // workflow — just report and keep the current palette.
            eprintln!("voice discovery failed for {backend}: {e:#}");
            eprintln!(
                "Keeping the current palette (curated or last discovered); nothing was changed."
            );
            Ok(())
        }
    }
}

/// `fono discover [--json]` — print the daemon's live mDNS registry.
async fn discover_cmd(paths: &Paths, json: bool) -> Result<()> {
    let resp = fono_ipc::request_any(
        &paths.client_ipc_socket_candidates(),
        &fono_ipc::Request::ListDiscovered,
    )
    .await?;
    let peers = match resp {
        fono_ipc::Response::Discovered(p) => p,
        fono_ipc::Response::Error(e) => return Err(anyhow::anyhow!(e)),
        _ => return Err(anyhow::anyhow!("unexpected response from daemon")),
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&peers)?);
        return Ok(());
    }
    if peers.is_empty() {
        println!(
            "no LAN peers discovered (ensure the daemon is running and any LAN server has [server.wyoming].enabled = true)"
        );
        return Ok(());
    }
    println!(
        "KIND     HOST                         PORT   PROTO          MODEL                    AUTH   NAME"
    );
    for p in &peers {
        println!(
            "{:<8} {:<28} {:<6} {:<14} {:<24} {:<6} {}",
            p.kind,
            p.hostname,
            p.port,
            if p.proto.is_empty() { "-" } else { &p.proto },
            p.model.as_deref().unwrap_or("-"),
            if p.auth_required { "token" } else { "none" },
            p.name,
        );
    }
    Ok(())
}

fn history_cmd(
    paths: &Paths,
    search: Option<&str>,
    limit: usize,
    json: bool,
    last: bool,
) -> Result<()> {
    let db = fono_core::history::HistoryDb::open(&paths.history_db())?;
    let rows = if last {
        db.recent(1)?
    } else if let Some(q) = search {
        db.search(q, limit)?
    } else {
        db.recent(limit)?
    };
    if last {
        if rows.is_empty() {
            println!("(no history yet)");
            return Ok(());
        }
        let t = &rows[0];
        if json {
            let v = serde_json::json!({
                "id": t.id,
                "ts": t.ts,
                "duration_ms": t.duration_ms,
                "raw": t.raw,
                "cleaned": t.cleaned,
                "app_class": t.app_class,
                "app_title": t.app_title,
                "stt_backend": t.stt_backend,
                "polish_backend": t.polish_backend,
                "language": t.language,
            });
            println!("{}", serde_json::to_string_pretty(&v)?);
        } else {
            println!("id           : {:?}", t.id);
            println!("ts           : {}", t.ts);
            println!("duration_ms  : {:?}", t.duration_ms);
            println!("language     : {:?}", t.language);
            println!("app_class    : {:?}", t.app_class);
            println!("app_title    : {:?}", t.app_title);
            println!("stt_backend  : {:?}", t.stt_backend);
            println!("polish_backend  : {:?}", t.polish_backend);
            println!("raw          : {}", t.raw);
            println!("cleaned      : {}", t.cleaned.as_deref().unwrap_or("(none — no polish)"));
        }
        return Ok(());
    }
    if json {
        let arr: Vec<_> = rows
            .iter()
            .map(|t| {
                serde_json::json!({
                    "id": t.id,
                    "ts": t.ts,
                    "raw": t.raw,
                    "cleaned": t.cleaned,
                    "language": t.language,
                    "stt_backend": t.stt_backend,
                    "polish_backend": t.polish_backend,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&arr)?);
    } else if rows.is_empty() {
        println!("(no history yet)");
    } else {
        for t in rows {
            let text = t.cleaned.as_deref().unwrap_or(&t.raw);
            println!("[{}] {}", t.ts, text);
        }
    }
    Ok(())
}

async fn config_cmd(paths: &Paths, action: ConfigCmd) -> Result<()> {
    match action {
        ConfigCmd::Path => {
            println!("{}", paths.config_file().display());
        }
        ConfigCmd::Show => {
            let cfg = Config::load(&paths.config_file())?;
            println!("{}", toml::to_string_pretty(&cfg)?);
        }
        ConfigCmd::Edit => {
            let editor = std::env::var("EDITOR").unwrap_or_else(|_| "nano".to_string());
            let status = std::process::Command::new(&editor).arg(paths.config_file()).status()?;
            if !status.success() {
                return Err(anyhow::anyhow!("{editor} exited with {status}"));
            }
        }
        ConfigCmd::Web => config_web_cmd(paths)?,
        ConfigCmd::Languages { languages, from_home_assistant } => {
            let list = match (languages, from_home_assistant) {
                (_, Some(url)) => home_assistant_languages(&url).await?,
                (Some(list), None) => language_list(list.split(',')),
                (None, None) => unreachable!("clap requires one"),
            };
            if list.is_empty() {
                anyhow::bail!("no languages given");
            }
            let mut cfg = Config::load(&paths.config_file())?;
            cfg.general.languages.clone_from(&list);
            cfg.save(&paths.config_file())?;
            println!("languages: {}", list.join(", "));
        }
        ConfigCmd::HomeAssistant { url } => {
            let mut cfg = Config::load(&paths.config_file())?;
            if add_home_assistant_tools(&mut cfg, &url) {
                cfg.save(&paths.config_file())?;
                println!("the assistant can now control Home Assistant through {url}");
            }
        }
    }
    let _ = Secrets::load(&paths.secrets_file())?; // surface mode errors
    Ok(())
}

/// Language codes as Fono stores them: lower-case base codes (`pt-BR` →
/// `pt`), blanks dropped, each once, in the order given.
fn language_list<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let code = item.trim().split(['-', '_']).next().unwrap_or_default().to_lowercase();
        if !code.is_empty() && !out.contains(&code) {
            out.push(code);
        }
    }
    out
}

/// Home Assistant's languages, most important first: the preferred voice
/// assistant's, Home Assistant's own, the other voice assistants', then
/// English.
fn order_home_assistant_languages(
    home: Option<&str>,
    preferred: Option<&str>,
    assistants: &[&str],
) -> Vec<String> {
    language_list(preferred.into_iter().chain(home).chain(assistants.iter().copied()).chain(["en"]))
}

/// Ask Home Assistant over its websocket API for its language and the
/// languages of its voice assistants.
#[cfg(feature = "realtime")]
async fn home_assistant_languages(url: &str) -> Result<Vec<String>> {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let token = std::env::var("HOME_ASSISTANT_TOKEN")
        .ok()
        .filter(|t| !t.is_empty())
        .ok_or_else(|| anyhow::anyhow!("HOME_ASSISTANT_TOKEN is not set"))?;
    let talk = async {
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await?;
        let next =
            async |ws: &mut tokio_tungstenite::WebSocketStream<_>| -> Result<serde_json::Value> {
                loop {
                    match ws.next().await {
                        Some(Ok(Message::Text(t))) => return Ok(serde_json::from_str(&t)?),
                        Some(Ok(_)) => {}
                        Some(Err(e)) => return Err(e.into()),
                        None => anyhow::bail!("Home Assistant closed the connection"),
                    }
                }
            };
        next(&mut ws).await?; // auth_required
        let auth = serde_json::json!({"type": "auth", "access_token": token});
        ws.send(Message::Text(auth.to_string())).await?;
        let reply = next(&mut ws).await?;
        if reply["type"] != "auth_ok" {
            anyhow::bail!("Home Assistant refused the token");
        }
        let mut ask = async |id: u64, kind: &str| -> Result<serde_json::Value> {
            let req = serde_json::json!({"id": id, "type": kind});
            ws.send(Message::Text(req.to_string())).await?;
            loop {
                let msg = next(&mut ws).await?;
                if msg["id"] == id {
                    return Ok(msg["result"].clone());
                }
            }
        };
        let config = ask(1, "get_config").await?;
        let pipelines = ask(2, "assist_pipeline/pipeline/list").await.unwrap_or_default();
        Ok::<_, anyhow::Error>((config, pipelines))
    };
    let (config, pipelines) = tokio::time::timeout(std::time::Duration::from_secs(15), talk)
        .await
        .map_err(|_| anyhow::anyhow!("Home Assistant did not answer within 15 s"))??;
    let list = pipelines["pipelines"].as_array().cloned().unwrap_or_default();
    let preferred = pipelines["preferred_pipeline"].as_str();
    let lang_of = |p: &serde_json::Value| p["language"].as_str().map(str::to_owned);
    let preferred_lang = list.iter().find(|p| p["id"].as_str() == preferred).and_then(lang_of);
    let others: Vec<String> = list.iter().filter_map(lang_of).collect();
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    Ok(order_home_assistant_languages(
        config["language"].as_str(),
        preferred_lang.as_deref(),
        &others,
    ))
}

#[cfg(not(feature = "realtime"))]
async fn home_assistant_languages(_url: &str) -> Result<Vec<String>> {
    anyhow::bail!("this build of Fono cannot talk to Home Assistant's websocket API")
}

/// Add Home Assistant's MCP server at `url` to the assistant's tools and
/// turn tools on. `false` when a server with that address is already set
/// up, so a repeat leaves the user's choices alone.
fn add_home_assistant_tools(cfg: &mut Config, url: &str) -> bool {
    let tools = &mut cfg.assistant.tools;
    if tools.mcp.iter().any(|s| s.url.trim_end_matches('/') == url.trim_end_matches('/')) {
        return false;
    }
    tools.mcp.push(fono_core::config::McpClientServer {
        name: "Home Assistant".into(),
        url: url.into(),
        ..Default::default()
    });
    tools.enabled = true;
    true
}

/// `fono config web` — make sure `[server.web]` is enabled, then open
/// the settings page in the default browser if the daemon's listener
/// answers. The CLI cannot start the listener inside a running daemon;
/// when the port is closed it prints what to do instead (restart the
/// daemon, or use the tray's "Settings…" entry which lazy-starts it).
fn config_web_cmd(paths: &Paths) -> Result<()> {
    let mut cfg = Config::load(&paths.config_file())?;
    if !cfg.server.web.enabled {
        cfg.server.web.enabled = true;
        cfg.save(&paths.config_file())?;
        println!("Enabled [server.web] in {}", paths.config_file().display());
    }
    let web = &cfg.server.web;
    let host = if web.bind == "0.0.0.0" || web.bind == "::" { "127.0.0.1" } else { &web.bind };
    // Loopback callers are always trusted, so a locally-opened settings
    // page needs no token in the URL.
    let url = format!("http://{host}:{}/", web.port);
    let listening = std::net::ToSocketAddrs::to_socket_addrs(&format!("{host}:{}", web.port))
        .ok()
        .and_then(|mut a| a.next())
        .is_some_and(|addr| {
            std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500))
                .is_ok()
        });
    if listening {
        println!("Opening {url}");
        crate::daemon::open_url(&url);
    } else {
        println!(
            "The settings page isn't listening on {host}:{} yet.\n\
             Start (or restart) the daemon — `fono` — then rerun `fono config web`,\n\
             or click \"Settings…\" in the tray menu, which starts it on demand.\n\
             URL: {url}",
            web.port
        );
    }
    Ok(())
}

async fn models_cmd(paths: &Paths, action: ModelsCmd) -> Result<()> {
    use fono_stt::{ModelRegistry, Quantization, QuantizationPref};
    match action {
        ModelsCmd::List => {
            for m in ModelRegistry::all() {
                let default_quant = m.default_quantization;
                let dest =
                    paths.whisper_models_dir().join(ModelRegistry::filename(m.name, default_quant));
                let marker = if dest.exists() { "[installed]" } else { "           " };
                let kind = if m.multilingual { "multilingual" } else { "english-only" };
                println!(
                    "{marker} whisper:{:<15} default={:<5} {:>5} MB  {kind}",
                    m.name,
                    default_quant.as_str(),
                    m.approx_mb,
                );
                // List alternative quantizations (skip the default itself).
                for v in m.quantizations {
                    if v.quantization == default_quant {
                        continue;
                    }
                    let alt = paths
                        .whisper_models_dir()
                        .join(ModelRegistry::filename(m.name, v.quantization));
                    let alt_marker = if alt.exists() { "[installed]" } else { "           " };
                    println!(
                        "{alt_marker}   └─ {:<5} {:>5} MB  (install with \
                         `fono models install {} --quantization {}`)",
                        v.quantization.as_str(),
                        v.approx_mb,
                        m.name,
                        v.quantization.as_str(),
                    );
                }
            }
        }
        ModelsCmd::Install { name, quantization } => {
            let m = ModelRegistry::get(&name)
                .ok_or_else(|| anyhow::anyhow!("unknown model {name:?}"))?;
            let pref = QuantizationPref::parse(&quantization).ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid --quantization {quantization:?} — expected \
                     `auto`, `fp16`, `q5_1`, or `q8_0`"
                )
            })?;
            let quant = ModelRegistry::resolve_quantization(m, pref).map_err(anyhow::Error::msg)?;
            let variant = ModelRegistry::variant_for(m, quant)
                .expect("resolve_quantization guarantees the variant exists");
            let dest = paths.whisper_models_dir().join(ModelRegistry::filename(m.name, quant));
            if dest.exists() {
                println!("already installed: {}", dest.display());
                return Ok(());
            }
            let url = ModelRegistry::url_for(m, quant)
                .expect("variant lookup succeeded so URL must resolve");
            println!(
                "Downloading {} ({}) — {} MB\n  from {url}\n  to   {}",
                m.name,
                quant,
                variant.approx_mb,
                dest.display()
            );
            fono_download::download(&url, &dest, variant.sha256).await?;
            println!("Installed: {}", dest.display());
        }
        ModelsCmd::Remove { name } => {
            // Remove every quantization variant of the model (so users
            // don't have to remember which one was on disk). Unknown
            // model names fall through to a single best-effort attempt.
            let mut removed = 0usize;
            if let Some(m) = ModelRegistry::get(&name) {
                for q in [Quantization::Fp16, Quantization::Q5_1, Quantization::Q8_0] {
                    let path = paths.whisper_models_dir().join(ModelRegistry::filename(m.name, q));
                    if path.exists() {
                        std::fs::remove_file(&path)?;
                        println!("removed {}", path.display());
                        removed += 1;
                    }
                }
            } else {
                let path = paths.whisper_models_dir().join(format!("ggml-{name}.bin"));
                if path.exists() {
                    std::fs::remove_file(&path)?;
                    println!("removed {}", path.display());
                    removed += 1;
                }
            }
            if removed == 0 {
                println!("not installed: {name}");
            }
        }
        ModelsCmd::Verify => {
            println!("model verification scheduled for a follow-up phase");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// `fono record` — one-shot capture → STT → LLM → inject from CLI.
// ---------------------------------------------------------------------
async fn record_cmd(
    paths: &Paths,
    no_inject: bool,
    max_seconds: u64,
    stt_override: Option<&str>,
    llm_override: Option<&str>,
    live: bool,
) -> Result<()> {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use fono_audio::{AudioCapture, CaptureConfig};
    use fono_core::{Config, Secrets};

    let mut config = Config::load(&paths.config_file())?;
    apply_backend_overrides(&mut config, stt_override, llm_override)?;
    let config = Arc::new(config);
    let secrets = Secrets::load(&paths.secrets_file())?;

    if live {
        return record_cmd_live(paths, &config, &secrets, max_seconds, no_inject).await;
    }

    let cap_cfg =
        CaptureConfig { target_sample_rate: fono_core::config::AUDIO_SAMPLE_RATE_HZ, source: None };
    let cap = AudioCapture::new(cap_cfg.clone());
    let handle = cap.start().context("start audio capture")?;
    eprintln!(
        "fono record: capturing from default input ({} Hz). Press Ctrl-C or wait \
         {max_seconds}s to stop.",
        cap_cfg.target_sample_rate
    );

    let started = Instant::now();
    let max = if max_seconds == 0 {
        Duration::from_secs(60 * 60)
    } else {
        Duration::from_secs(max_seconds)
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            eprintln!("fono record: stopped by Ctrl-C");
        }
        () = tokio::time::sleep(max) => {
            eprintln!("fono record: hit {max_seconds}s timeout");
        }
    }
    let elapsed = started.elapsed();
    let pcm = {
        let buf = handle.buffer.lock().expect("buffer mutex");
        buf.samples().to_vec()
    };
    drop(handle);

    let stt =
        fono_stt::build_stt(&config.stt, &config.general, &secrets, &paths.whisper_models_dir())?;
    let polish = fono_polish::build_polish(&config.polish, &secrets, &paths.polish_models_dir())?;

    eprintln!(
        "fono record: captured {} samples ({} ms); running STT…",
        pcm.len(),
        elapsed.as_millis()
    );
    let lang = config.general.language_override();
    let trans = stt.transcribe(&pcm, cap_cfg.target_sample_rate, lang).await?;
    let raw = trans.text.trim().to_string();
    if raw.is_empty() {
        eprintln!("fono record: STT returned empty text");
        return Ok(());
    }
    let final_text = if let Some(l) = polish.as_ref() {
        let ctx = fono_polish::FormatContext {
            main_prompt: config.polish.prompt.main.clone(),
            advanced_prompt: config.polish.prompt.advanced.clone(),
            dictionary: config.polish.prompt.dictionary.clone(),
            language: trans.language.clone(),
            ..Default::default()
        };
        match l.format(&raw, &ctx).await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("fono record: polish failed ({e:#}); using raw transcript");
                raw.clone()
            }
        }
    } else {
        raw.clone()
    };
    println!("{final_text}");
    if !no_inject {
        if let Err(e) = fono_inject::type_text(&final_text) {
            eprintln!("fono record: inject failed: {e:#}");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// `fono transcribe <PATH>` — WAV file → STT (+optional LLM) → stdout.
// ---------------------------------------------------------------------
async fn transcribe_cmd(
    paths: &Paths,
    wav: &std::path::Path,
    no_polish: bool,
    stt_override: Option<&str>,
    llm_override: Option<&str>,
) -> Result<()> {
    use fono_core::{Config, Secrets};

    let mut config = Config::load(&paths.config_file())?;
    apply_backend_overrides(&mut config, stt_override, llm_override)?;
    let secrets = Secrets::load(&paths.secrets_file())?;
    let (pcm, sample_rate) =
        read_wav_mono_f32(wav).with_context(|| format!("read wav {}", wav.display()))?;
    let stt =
        fono_stt::build_stt(&config.stt, &config.general, &secrets, &paths.whisper_models_dir())?;
    let polish = if no_polish {
        None
    } else {
        fono_polish::build_polish(&config.polish, &secrets, &paths.polish_models_dir())?
    };
    let trans = stt.transcribe(&pcm, sample_rate, None).await?;
    let raw = trans.text.trim().to_string();
    if let Some(l) = polish.as_ref() {
        let ctx = fono_polish::FormatContext {
            main_prompt: config.polish.prompt.main.clone(),
            advanced_prompt: config.polish.prompt.advanced.clone(),
            dictionary: config.polish.prompt.dictionary.clone(),
            language: trans.language.clone(),
            ..Default::default()
        };
        match l.format(&raw, &ctx).await {
            Ok(c) => println!("{c}"),
            Err(e) => {
                eprintln!("polish failed ({e:#}); raw transcript follows:");
                println!("{raw}");
            }
        }
    } else {
        println!("{raw}");
    }
    Ok(())
}

/// Minimal 16-bit-PCM mono WAV reader (no `hound` dep). Supports stereo
/// by averaging channels. Returns `(f32 samples in [-1.0, 1.0], rate)`.
fn read_wav_mono_f32(path: &std::path::Path) -> Result<(Vec<f32>, u32)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes)?;
    if bytes.len() < 44 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        anyhow::bail!("not a RIFF/WAVE file: {}", path.display());
    }
    let mut i = 12;
    let mut fmt_chans: u16 = 1;
    let mut fmt_rate: u32 = 16_000;
    let mut fmt_bps: u16 = 16;
    let mut data_off = 0;
    let mut data_len = 0;
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let sz =
            u32::from_le_bytes([bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]]) as usize;
        let body = i + 8;
        if id == b"fmt " {
            fmt_chans = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
            fmt_rate = u32::from_le_bytes([
                bytes[body + 4],
                bytes[body + 5],
                bytes[body + 6],
                bytes[body + 7],
            ]);
            fmt_bps = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
        } else if id == b"data" {
            data_off = body;
            data_len = sz;
            break;
        }
        i = body + sz;
    }
    if data_off == 0 {
        anyhow::bail!("no `data` chunk in {}", path.display());
    }
    if fmt_bps != 16 {
        anyhow::bail!("only 16-bit PCM supported (got {fmt_bps}-bit)");
    }
    let body = &bytes[data_off..data_off + data_len];
    let frames = body.len() / 2 / fmt_chans as usize;
    let mut out = Vec::with_capacity(frames);
    for f_i in 0..frames {
        let mut sum = 0f32;
        for c in 0..fmt_chans {
            let off = (f_i * fmt_chans as usize + c as usize) * 2;
            let s = i16::from_le_bytes([body[off], body[off + 1]]);
            sum += f32::from(s) / f32::from(i16::MAX);
        }
        out.push(sum / f32::from(fmt_chans));
    }
    Ok((out, fmt_rate))
}

// ---------------------------------------------------------------------
// `fono hwprobe` — print the hardware snapshot + recommended local tier.
// ---------------------------------------------------------------------

/// Recommendation surfaced by `fono hwprobe`. Computed by replaying the
/// wizard's shortlist logic (`build_local_stt_shortlist`) against this
/// host's snapshot so the report agrees with the model the wizard would
/// actually pick — not the static tier→model lookup table, which doesn't
/// know about per-model affordability.
struct HwprobeRecommendation {
    model: &'static str,
    accuracy: crate::wizard::AccuracyBucket,
}

fn compute_hwprobe_recommendation(
    paths: &Paths,
    snap: &fono_core::HardwareSnapshot,
) -> Option<HwprobeRecommendation> {
    // Pull configured languages if a config exists so the recommendation
    // matches the wizard's accuracy ranking for this user's selection.
    // Fall back to OS-detected locales, then to an empty list (which
    // makes `accuracy_for_langs` score against English WERs).
    let langs: Vec<String> = Config::load(&paths.config_file())
        .ok()
        .map(|c| c.general.languages)
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| {
            fono_core::locale::detect_user_languages_ranked().into_iter().map(|d| d.code).collect()
        });
    let english_only = !langs.is_empty() && langs.iter().all(|l| l == "en");
    // Affordability is computed against the inference path this binary
    // can actually use: the CPU variant has no Vulkan inference
    // backend, so a probed GPU must not feed into the shortlist on a
    // CPU build (see `HardwareSnapshot::for_inference`).
    let inference_snap =
        snap.for_inference(matches!(crate::variant::VARIANT, crate::variant::Variant::Gpu));
    let shortlist = crate::wizard::build_local_stt_shortlist(english_only, &langs, &inference_snap);
    shortlist
        .into_iter()
        .next()
        .map(|e| HwprobeRecommendation { model: e.model.name, accuracy: e.accuracy })
}

fn accuracy_label(acc: crate::wizard::AccuracyBucket) -> &'static str {
    use crate::wizard::AccuracyBucket;
    match acc {
        AccuracyBucket::Excellent => "excellent",
        AccuracyBucket::Good => "good",
        AccuracyBucket::Acceptable => "acceptable",
        AccuracyBucket::Inaccurate => "inaccurate",
        AccuracyBucket::Unknown => "untested",
    }
}

fn hwprobe_cmd(paths: &Paths, json: bool) {
    use fono_core::{hwcheck, vulkan_probe};
    let mut snap = hwcheck::probe(&paths.cache_dir);
    // Reuse the same Vulkan probe the update / tray flow does (loads
    // libvulkan.so.1 in a subprocess and enumerates physical devices).
    // The result is cached for the lifetime of the process, so calling
    // it here costs nothing if the daemon already probed at startup.
    let vulkan = vulkan_probe::probe();
    // Upgrade `host_gpu` based on the Vulkan probe (no-op on Apple
    // Silicon, which already starts at Integrated). See ADR 0028.
    if snap.host_gpu == hwcheck::HostGpu::None {
        snap.host_gpu = vulkan.host_gpu_class();
    }
    let tier = snap.tier();
    let rec = compute_hwprobe_recommendation(paths, &snap);
    let vulkan_usable = vulkan.is_usable();
    // Suggest an accelerated build only when (a) this is the CPU-only
    // ship and (b) the host has a usable Vulkan device. Matches the
    // logic that lights up the tray's "Update for GPU acceleration"
    // entry (`fono_update::desired_asset_prefix`).
    let suggest_vulkan_upgrade =
        crate::variant::VARIANT == crate::variant::Variant::Cpu && vulkan_usable;
    if json {
        let vulkan_devices: Vec<serde_json::Value> = match &vulkan {
            vulkan_probe::Outcome::Available { devices } => devices
                .iter()
                .map(|d| {
                    serde_json::json!({
                        "name": d.name,
                        "class": match d.class {
                            vulkan_probe::DeviceClass::Integrated => "integrated",
                            vulkan_probe::DeviceClass::Discrete => "discrete",
                            vulkan_probe::DeviceClass::Virtual => "virtual",
                            vulkan_probe::DeviceClass::Cpu => "cpu",
                        },
                        "supports_fp16": d.supports_fp16,
                        "supports_cooperative_matrix": d.supports_cooperative_matrix,
                    })
                })
                .collect(),
            vulkan_probe::Outcome::NotAvailable { .. } => Vec::new(),
        };
        let v = serde_json::json!({
            "snapshot": snap,
            "tier": tier.as_str(),
            "default_whisper_model": rec.as_ref().map_or_else(
                || fono_stt::registry::ModelRegistry::pick_default_local(
                    &snap.for_inference(matches!(
                        crate::variant::VARIANT,
                        crate::variant::Variant::Gpu
                    )),
                ),
                |r| r.model,
            ),
            "recommendation": rec.as_ref().map(|r| serde_json::json!({
                "model": r.model,
                "accuracy": accuracy_label(r.accuracy),
            })),
            "local_default": tier.local_default(),
            "variant": crate::variant::VARIANT.label(),
            "host_gpu": match snap.host_gpu {
                fono_core::hwcheck::HostGpu::None => "none",
                fono_core::hwcheck::HostGpu::Integrated => "integrated",
                fono_core::hwcheck::HostGpu::IntegratedTensor => "integrated-tensor",
                fono_core::hwcheck::HostGpu::Discrete => "discrete",
            },
            "vulkan_available": vulkan_usable,
            "vulkan_devices": vulkan_devices,
            "suggest_vulkan_upgrade": suggest_vulkan_upgrade,
            "suitability": match snap.suitability() {
                Ok(()) => serde_json::Value::Null,
                Err(reason) => serde_json::Value::String(reason.to_string()),
            },
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return;
    }
    let ram_gb = snap.total_ram_bytes / (1024 * 1024 * 1024);
    let disk_gb = snap.free_disk_bytes / (1024 * 1024 * 1024);
    let isa = if snap.cpu_features.avx2 {
        "AVX2"
    } else if snap.cpu_features.neon {
        "NEON"
    } else {
        "no-vec"
    };
    println!("cores : {} physical / {} logical  ({isa})", snap.physical_cores, snap.logical_cores);
    println!("ram   : {ram_gb} GB total · disk free : {disk_gb} GB · {}/{}", snap.os, snap.arch);
    match &rec {
        Some(r) => println!(
            "tier  : {} (recommends whisper-{} — accuracy: {})",
            tier.as_str(),
            r.model,
            accuracy_label(r.accuracy),
        ),
        None => println!(
            "tier  : {} (no local model fits this host — cloud STT recommended)",
            tier.as_str(),
        ),
    }
    println!("build : {} ({})", crate::variant::VARIANT.label(), vulkan.summary_line());
    if let Err(reason) = snap.suitability() {
        println!("note  : unsuitable for local — {reason}");
    }
    if suggest_vulkan_upgrade {
        println!(
            "accel : GPU detected but this is the CPU-only build. \
             Run `fono update` to switch to the GPU fono build."
        );
    }
}

// ---------------------------------------------------------------------
// `fono use …` — switch active STT / LLM (provider-switching plan S4).
// ---------------------------------------------------------------------

/// Mutate `config` so that future `build_stt` / `build_polish` calls pick
/// up the requested backend. Used both by `fono use` (persisted) and
/// the per-call `--stt` / `--polish` overrides on `record` / `transcribe`
/// (provider-switching plan task S6).
fn apply_backend_overrides(
    cfg: &mut Config,
    stt: Option<&str>,
    polish: Option<&str>,
) -> Result<()> {
    use fono_core::providers::parse_llm_backend;
    if let Some(s) = stt {
        set_active_stt(cfg, parse_usable_stt(s)?);
    }
    if let Some(l) = polish {
        let backend = parse_llm_backend(l).ok_or_else(|| {
            anyhow::anyhow!(
                "unknown polish backend {l:?}; valid: none, local, network, cerebras, \
                 groq, openai, anthropic, openrouter, gemini"
            )
        })?;
        set_active_llm(cfg, backend);
    }
    Ok(())
}

/// Atomically swap the active STT backend in the config struct without
/// touching unrelated fields. Provider-switching plan task S5 — never
/// drop user customisations (hotkeys, prompts, history settings).
/// Parse a speech-to-text backend the user asked for, refusing names Fono
/// knows but has no client for.
fn parse_usable_stt(s: &str) -> Result<fono_core::config::SttBackend> {
    use fono_core::providers::{parse_stt_backend, stt_backend_str, stt_backend_wired};
    let backend = parse_stt_backend(s)
        .ok_or_else(|| anyhow::anyhow!("unknown STT backend {s:?}; valid: local, groq, openai, deepgram, gemini, elevenlabs, speechmatics, cartesia, openrouter, wyoming"))?;
    if !stt_backend_wired(&backend) {
        anyhow::bail!(
            "{} speech-to-text isn't available in Fono yet; valid: local, groq, openai, deepgram, gemini, elevenlabs, speechmatics, cartesia, openrouter, wyoming",
            stt_backend_str(&backend)
        );
    }
    Ok(backend)
}

pub fn set_active_stt(cfg: &mut Config, backend: fono_core::config::SttBackend) {
    cfg.stt.backend = backend;
    // Clear stale cloud sub-block so the factory falls through to the
    // canonical env-var. Local STT keeps cfg.stt.local.* intact.
    cfg.stt.cloud = None;
}

/// Atomically swap the active assistant backend, mirroring
/// [`set_active_llm`]. Enables the assistant when a real backend is
/// selected and disables it on `None`.
pub fn set_active_assistant(cfg: &mut Config, backend: fono_core::config::LlmBackend) {
    use fono_core::config::LlmBackend;
    cfg.assistant.backend = backend;
    cfg.assistant.enabled = !matches!(backend, LlmBackend::None);
    // Clear the stale cloud sub-block so the factory falls through to
    // the canonical env var and the catalogue's default model. The
    // `[assistant.network]` block is deliberately kept: it holds the
    // user's own server address, which is expensive to retype and is
    // simply ignored while another backend is active.
    cfg.assistant.cloud = fono_core::config::LlmCloud::default();
}

/// Atomically swap the active TTS backend. `wyoming_uri` populates
/// `[tts.wyoming].uri` when the backend is Wyoming; ignored otherwise.
pub fn set_active_tts(
    cfg: &mut Config,
    backend: fono_core::config::TtsBackend,
    wyoming_uri: Option<String>,
) {
    use fono_core::config::{TtsBackend, TtsWyoming};
    use fono_core::providers::tts_backend_str;
    cfg.tts.backend = backend.clone();
    cfg.tts.cloud = None;
    // Reset `voice` to the new backend's catalogue default so a voice ID
    // valid for the previous provider (e.g. a Cartesia UUID, or an
    // OpenAI "alloy") doesn't leak into the next one and trigger a 400
    // ("voice must be one of ..."). Wyoming and None have no catalogue
    // entry — clear to empty so the server / factory picks its own
    // default. Mirrors `wizard::apply_primary_provider`.
    cfg.tts.voice = fono_core::provider_catalog::find(tts_backend_str(&backend))
        .and_then(|entry| entry.tts.as_ref())
        .map(|tts_def| tts_def.default_voice.to_string())
        .unwrap_or_default();
    if matches!(backend, TtsBackend::Wyoming) {
        let uri = wyoming_uri.unwrap_or_else(|| {
            cfg.tts
                .wyoming
                .as_ref()
                .map(|w| w.uri.clone())
                .filter(|u| !u.is_empty())
                .unwrap_or_else(|| fono_tts::defaults::DEFAULT_WYOMING_URI.to_string())
        });
        cfg.tts.wyoming = Some(TtsWyoming { uri, ..TtsWyoming::default() });
    } else {
        cfg.tts.wyoming = None;
    }
}

/// Atomically swap the active polish backend. Enables/disables cleanup as
/// appropriate (None → disabled, anything else → enabled).
pub fn set_active_llm(cfg: &mut Config, backend: fono_core::config::LlmBackend) {
    use fono_core::config::LlmBackend;
    cfg.polish.backend = backend;
    cfg.polish.enabled = !matches!(backend, LlmBackend::None);
    // Same reasoning as `set_active_assistant`: drop the cloud override,
    // keep the user's own server address.
    cfg.polish.cloud = fono_core::config::LlmCloud::default();
}

#[allow(clippy::too_many_lines)]
async fn use_cmd(paths: &Paths, action: UseCmd) -> Result<()> {
    use fono_core::config::{LlmBackend, SttBackend};
    use fono_core::providers::{
        cloud_pair, llm_backend_str, parse_llm_backend, parse_tts_backend, stt_backend_str,
        tts_backend_str,
    };

    let path = paths.config_file();
    let mut cfg = Config::load(&path)?;
    let summary: String = match action {
        UseCmd::Stt { backend, uri } => {
            let b = parse_usable_stt(&backend)?;
            if let Some(uri) = uri {
                if b != fono_core::config::SttBackend::Wyoming {
                    anyhow::bail!("--uri only applies to `fono use stt wyoming`");
                }
                cfg.stt.wyoming.get_or_insert_with(Default::default).uri = uri;
            } else if b == fono_core::config::SttBackend::Wyoming
                && cfg.stt.wyoming.as_ref().is_none_or(|w| w.uri.trim().is_empty())
            {
                anyhow::bail!(
                    "`fono use stt wyoming` needs a server: add `--uri tcp://host:10300`, \
                     or pick one under Discovered on LAN in the tray (`fono discover` lists them)"
                );
            }
            set_active_stt(&mut cfg, b.clone());
            cfg.save(&path)?;
            format!("stt = {}", stt_backend_str(&b))
        }
        UseCmd::Polish { backend } => {
            let b = parse_llm_backend(&backend).ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown polish backend {backend:?}; try none, local, network, \
                     cerebras, groq, openai, …"
                )
            })?;
            set_active_llm(&mut cfg, b);
            cfg.save(&path)?;
            format!("polish = {}", llm_backend_str(&b))
        }
        UseCmd::Assistant { backend } => {
            let b = parse_llm_backend(&backend).ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown assistant backend {backend:?}; try none, local, network, \
                     anthropic, cerebras, openai, groq, openrouter, gemini"
                )
            })?;
            set_active_assistant(&mut cfg, b);
            cfg.save(&path)?;
            format!("assistant = {}", llm_backend_str(&b))
        }
        UseCmd::Tts { backend, uri } => {
            let b = parse_tts_backend(&backend).ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown TTS backend {backend:?}; try none, local, wyoming, openai, \
                     groq, openrouter, cartesia, deepgram, speechmatics"
                )
            })?;
            set_active_tts(&mut cfg, b.clone(), uri);
            cfg.save(&path)?;
            format!("tts = {}", tts_backend_str(&b))
        }
        UseCmd::Inject { backend } => {
            // Accepted values mirror `fono_inject::Injector::detect()`'s
            // env-override parser. We validate up front so a typo prints
            // a sensible error instead of silently routing to clipboard.
            let normalized = backend.trim().to_ascii_lowercase();
            let accepted =
                ["auto", "clipboard", "none", "xdotool", "wtype", "ydotool", "xtest", "enigo"];
            if !accepted.contains(&normalized.as_str()) {
                anyhow::bail!(
                    "unknown inject backend {backend:?}; try one of: \
                     auto, clipboard, xdotool, wtype, ydotool, xtest, enigo, none"
                );
            }
            cfg.inject.backend.clone_from(&normalized);
            cfg.save(&path)?;
            // Friendly footer for the GNOME-Wayland xdotool opt-in.
            if normalized == "xdotool" {
                eprintln!(
                    "Note: on GNOME-Wayland, the next dictation will trigger GNOME's \
                     \"Allow input emulation\" permission dialog once. \
                     This is GNOME's security gate for keystroke synthesis (not a network \
                     feature, not Fono-specific) — click Allow if you trust us."
                );
            }
            format!("inject = {normalized}")
        }
        UseCmd::Cloud { provider } => {
            let (s, l) = cloud_pair(&provider).ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown cloud preset {provider:?}; try groq, gemini, cerebras, openai, \
                     anthropic, openrouter, deepgram, elevenlabs, speechmatics, cartesia"
                )
            })?;
            set_active_stt(&mut cfg, s.clone());
            set_active_llm(&mut cfg, l);
            cfg.save(&path)?;
            format!(
                "cloud preset {provider}: stt = {}, polish = {}",
                stt_backend_str(&s),
                llm_backend_str(&l),
            )
        }
        UseCmd::Local => {
            set_active_stt(&mut cfg, SttBackend::Local);
            set_active_llm(&mut cfg, LlmBackend::None);
            cfg.save(&path)?;
            "local: stt = local (whisper), polish = none".to_string()
        }
        UseCmd::McpServer { state } => {
            let on = match state.trim().to_ascii_lowercase().as_str() {
                "on" | "true" | "1" | "enable" | "enabled" => true,
                "off" | "false" | "0" | "disable" | "disabled" => false,
                _ => anyhow::bail!("expected `on` or `off`, got {state:?}"),
            };
            cfg.mcp.enabled = on;
            cfg.save(&path)?;
            format!("mcp.server.enabled = {on}")
        }
        UseCmd::Show => {
            print_show(paths, &cfg).await;
            return Ok(());
        }
    };

    println!("{summary}");

    // Hot-reload the running daemon (provider-switching plan S11). When
    // the daemon is not running this is a no-op with a friendly hint.
    match fono_ipc::request_any(&paths.client_ipc_socket_candidates(), &fono_ipc::Request::Reload)
        .await
    {
        Ok(fono_ipc::Response::Text(t)) => println!("daemon: {t}"),
        Ok(fono_ipc::Response::Ok) => println!("daemon: reloaded"),
        Ok(fono_ipc::Response::Error(e)) => println!("daemon reload error: {e}"),
        Ok(fono_ipc::Response::Discovered(_) | fono_ipc::Response::SpeakOn(_)) => {
            println!("daemon: reloaded");
        }
        Ok(fono_ipc::Response::McpListenCancelled | fono_ipc::Response::McpFloorBusy) => {
            println!("daemon: reloaded");
        }
        Err(_) => println!("daemon: not running (config saved; will apply on next start)"),
    }
    Ok(())
}

async fn print_show(paths: &Paths, cfg: &Config) {
    use fono_core::config::LlmBackend;
    use fono_core::providers::{llm_backend_str, stt_backend_str, tts_backend_str};
    // A `network` backend is meaningless without its endpoint, so show it.
    fn llm_line(backend: LlmBackend, url: &str, enabled: bool) -> String {
        use std::fmt::Write as _;
        let mut s = llm_backend_str(&backend).to_string();
        if matches!(backend, LlmBackend::Network) {
            let url = url.trim();
            if url.is_empty() {
                s.push_str(" (no url set)");
            } else {
                let _ = write!(s, " ({url})");
            }
        }
        if !enabled {
            s.push_str(" (disabled)");
        }
        s
    }
    println!("config: {}", paths.config_file().display());
    println!("  stt      : {}", stt_backend_str(&cfg.stt.backend));
    println!(
        "  polish   : {}",
        llm_line(cfg.polish.backend, &cfg.polish.network.url, cfg.polish.enabled)
    );
    println!(
        "  assistant: {}",
        llm_line(cfg.assistant.backend, &cfg.assistant.network.url, cfg.assistant.enabled)
    );
    println!("  tts      : {}", tts_backend_str(&cfg.tts.backend));
    match fono_ipc::request_any(&paths.client_ipc_socket_candidates(), &fono_ipc::Request::Status)
        .await
    {
        Ok(fono_ipc::Response::Text(t)) => println!("daemon: {t}"),
        Ok(_) => println!("daemon: running"),
        Err(_) => println!("daemon: not running"),
    }
}

// ---------------------------------------------------------------------
// `fono keys …` — manage secrets.toml (provider-switching plan S7).
// ---------------------------------------------------------------------

async fn keys_cmd(paths: &Paths, action: KeysCmd) -> Result<()> {
    let secrets_path = paths.secrets_file();
    match action {
        KeysCmd::List => {
            let secrets = Secrets::load(&secrets_path)?;
            print_keys_list(&secrets);
        }
        KeysCmd::Add { name, value } => {
            let mut secrets = Secrets::load(&secrets_path).unwrap_or_default();
            let val = match value {
                Some(v) => v,
                None => prompt_for_secret(&name)?,
            };
            secrets.insert(&name, val);
            secrets.save(&secrets_path)?;
            println!("added {name} → {}", secrets_path.display());
            // Hot-reload so the daemon picks up the new key.
            let _ = fono_ipc::request_any(
                &paths.client_ipc_socket_candidates(),
                &fono_ipc::Request::Reload,
            )
            .await;
        }
        KeysCmd::Connect => {
            let pasted = prompt_for_secret("the API key")?;
            let Some(entry) = fono_core::onboarding::detect_provider(&pasted) else {
                anyhow::bail!("this doesn't look like an API key from a service Fono knows");
            };
            let key = fono_core::onboarding::key_candidate(&pasted).unwrap_or_default();
            let mut secrets = Secrets::load(&secrets_path).unwrap_or_default();
            secrets.insert(entry.key_env, key);
            secrets.save(&secrets_path)?;
            let config_path = paths.config_file();
            let mut config = Config::load(&config_path)?;
            crate::wizard::connect_provider(&mut config, entry);
            config.save(&config_path)?;
            println!("connected {}", entry.display_name);
            let _ = fono_ipc::request_any(
                &paths.client_ipc_socket_candidates(),
                &fono_ipc::Request::Reload,
            )
            .await;
        }
        KeysCmd::Remove { name } => {
            let mut secrets = Secrets::load(&secrets_path).unwrap_or_default();
            if secrets.keys.remove(&name).is_some() {
                secrets.save(&secrets_path)?;
                println!("removed {name}");
                let _ = fono_ipc::request_any(
                    &paths.client_ipc_socket_candidates(),
                    &fono_ipc::Request::Reload,
                )
                .await;
            } else {
                println!("not found: {name}");
            }
        }
        KeysCmd::Check => {
            // List which keys are configured, then live-probe each one
            // in parallel so the user learns both "is it set up?" and
            // "does it actually work?" in a single command.
            let secrets = Secrets::load(&secrets_path).unwrap_or_default();
            print_keys_list(&secrets);
            print_keys_reachability(&secrets).await;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// `fono server keys …` — inbound API keys that authenticate callers to
// the local LLM/STT/TTS API and the web settings page. Distinct from
// `fono keys` (outbound provider keys in secrets.toml); these live in
// `api_keys.sqlite`, hashed at rest. Verified constant-time by the
// servers; usage is stored as bounded per-interval counters, never an
// access log. Secrets are shown exactly once, at creation.
// ---------------------------------------------------------------------

async fn server_cmd(paths: &Paths, action: ServerCmd) -> Result<()> {
    match action {
        ServerCmd::Keys { action } => server_keys_cmd(paths, action).await,
    }
}

/// Render an epoch-seconds instant as a coarse "N days ago" (past) or
/// "never" when absent — the CLI has no date-formatting dependency and
/// the web UI is the place for exact dates.
fn ago(ts: Option<i64>, now: i64) -> String {
    ts.map_or_else(
        || "never".to_string(),
        |t| {
            let d = (now - t) / 86_400;
            if d <= 0 {
                "today".to_string()
            } else {
                format!("{d}d ago")
            }
        },
    )
}

/// Render an expiry instant relative to now: "never", "in Nd", or
/// "expired".
fn until(ts: Option<i64>, now: i64) -> String {
    ts.map_or_else(
        || "never".to_string(),
        |t| {
            let d = (t - now) / 86_400;
            if t <= now {
                "expired".to_string()
            } else if d == 0 {
                "<1d".to_string()
            } else {
                format!("in {d}d")
            }
        },
    )
}

async fn server_keys_cmd(paths: &Paths, action: ServerKeysCmd) -> Result<()> {
    use fono_core::api_keys::ApiKeyStore;
    let store = ApiKeyStore::open(&paths.api_keys_db())
        .context("open api_keys.sqlite (the inbound API-key store)")?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    match action {
        ServerKeysCmd::List => {
            let keys = store.list()?;
            if keys.is_empty() {
                println!("no inbound API keys ({})", paths.api_keys_db().display());
                println!("create one with: fono server keys create <name>");
                return Ok(());
            }
            println!("inbound API keys ({}):", paths.api_keys_db().display());
            println!(
                "  {:>4}  {:<20} {:<16} {:<10} {:<10} {:<10} USAGE(month)",
                "ID", "NAME", "SECRET", "CREATED", "LAST USED", "EXPIRES"
            );
            for k in keys {
                let name = if k.revoked { format!("{} (revoked)", k.name) } else { k.name.clone() };
                println!(
                    "  {:>4}  {:<20} {:<16} {:<10} {:<10} {:<10} {}",
                    k.id,
                    name,
                    k.masked,
                    ago(Some(k.created_at), now),
                    ago(k.last_used_at, now),
                    until(k.expires_at, now),
                    k.usage_month,
                );
            }
        }
        ServerKeysCmd::Create { name, expires_in_days } => {
            let expires_at = expires_in_days.map(|d| now + d.max(0) * 86_400);
            let (view, secret) = store.create(&name, expires_at)?;
            println!("created inbound API key #{} {:?}", view.id, view.name);
            println!();
            println!("  {secret}");
            println!();
            println!("This secret is shown only once — copy it now. It is stored only as a");
            println!("hash and can never be shown again. Use it as a bearer token:");
            println!("  Authorization: Bearer {secret}");
        }
        ServerKeysCmd::Rename { id, name } => {
            store.rename(id, &name)?;
            println!("renamed key #{id} to {name:?}");
        }
        ServerKeysCmd::Expire { id, in_days, never } => {
            if !never && in_days.is_none() {
                anyhow::bail!("specify --in-days <N> or --never");
            }
            let expires_at = if never { None } else { in_days.map(|d| now + d.max(0) * 86_400) };
            store.set_expiry(id, expires_at)?;
            match expires_at {
                Some(_) => println!("key #{id} now expires {}", until(expires_at, now)),
                None => println!("key #{id} no longer expires"),
            }
        }
        ServerKeysCmd::Revoke { id } => {
            store.revoke(id)?;
            println!("revoked key #{id} (usage history kept; the key no longer authenticates)");
        }
        ServerKeysCmd::Delete { id } => {
            store.delete(id)?;
            println!("deleted key #{id} and its usage counters");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// `fono speaker …` — manage enrolled speakers for local voice biometrics.
// Voice prints live in `speakers.sqlite` (mode 0600) beside history.sqlite
// and never leave the machine. Enrollment/identification from audio
// (`enroll`, `test`, `identify`) land with the hosted model pack; the
// metadata verbs below (list/rename/remove) work today against the store.
// ---------------------------------------------------------------------

async fn speaker_cmd(paths: &Paths, action: SpeakerCmd) -> Result<()> {
    use fono_core::speakers::SpeakerStore;
    let store = SpeakerStore::open(&paths.speakers_db())
        .context("open speakers.sqlite (the enrolled-speaker voice-print store)")?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    match action {
        SpeakerCmd::List => {
            let speakers = store.list_speakers()?;
            if speakers.is_empty() {
                println!("no enrolled speakers ({})", paths.speakers_db().display());
                println!(
                    "enrollment from audio lands with the model pack; \
                     see `[speaker]` in your config to enable verification."
                );
                return Ok(());
            }
            println!("enrolled speakers ({}):", paths.speakers_db().display());
            println!(
                "  {:>4}  {:<24} {:<12} {:<12} CALIBRATED",
                "ID", "NAME", "UTTERANCES", "UPDATED"
            );
            for s in speakers {
                println!(
                    "  {:>4}  {:<24} {:<12} {:<12} {}",
                    s.id,
                    s.name,
                    s.utterance_count,
                    ago(Some(s.updated_at), now),
                    if s.calibration.is_some() { "yes" } else { "no" },
                );
            }
        }
        SpeakerCmd::Rename { id, name } => {
            store.rename(id, &name)?;
            println!("renamed speaker #{id} to {name:?}");
        }
        SpeakerCmd::Remove { id } => {
            store.remove(id)?;
            println!("removed speaker #{id} and all their voice prints");
        }
        SpeakerCmd::Test { id, clips } => {
            speaker_test_cmd(paths, &store, id, &clips).await?;
        }
    }
    Ok(())
}

/// `fono speaker test <id> <wav>...` — the CLI twin of the web "test my
/// voice" card. Loads the held-out WAVs (resampling to 16 kHz when needed),
/// runs the exact same calibration the daemon's `/api/speakers/{id}/calibrate`
/// endpoint runs (so results and the persisted calibration match), then prints
/// the distributions, self error-rate, recommended thresholds, latency, and a
/// plain-language verdict.
async fn speaker_test_cmd(
    paths: &Paths,
    store: &fono_core::speakers::SpeakerStore,
    id: i64,
    clips: &[std::path::PathBuf],
) -> Result<()> {
    // Resolve the speaker name up front so we fail clearly on a bad id.
    let name = store.list_speakers()?.into_iter().find(|s| s.id == id).map(|s| s.name).ok_or_else(
        || anyhow::anyhow!("no enrolled speaker with id {id} (see `fono speaker list`)"),
    )?;

    // Load each held-out clip to 16 kHz mono f32.
    let mut pcm_clips: Vec<Vec<f32>> = Vec::with_capacity(clips.len());
    for path in clips {
        let (pcm, rate) =
            read_wav_mono_f32(path).with_context(|| format!("read wav {}", path.display()))?;
        let pcm = resample_to_16k(pcm, rate);
        pcm_clips.push(pcm);
    }

    let value = crate::daemon::run_calibration(
        &paths.config_file(),
        &paths.cache_dir,
        &paths.speakers_db(),
        id,
        pcm_clips,
    )
    .await
    .map_err(|e| anyhow::anyhow!(e))?;

    print_speaker_test(id, &name, &value);
    Ok(())
}

/// Resample mono f32 PCM to 16 kHz using the shared rubato wrapper. A no-op
/// when already at 16 kHz.
fn resample_to_16k(pcm: Vec<f32>, rate: u32) -> Vec<f32> {
    if rate == 16_000 {
        return pcm;
    }
    match fono_audio::resample::Resampler::new(rate, 16_000) {
        Ok(mut r) => r.process(&pcm),
        Err(_) => pcm,
    }
}

/// Pretty-print the calibration JSON returned by `run_calibration`.
fn print_speaker_test(id: i64, name: &str, v: &serde_json::Value) {
    let g = &v["genuine"];
    let im = &v["impostor"];
    let lat = &v["latency_ms"];
    let eer = v["eer"].as_f64().unwrap_or(0.0);
    let get = |x: &serde_json::Value| x.as_f64().unwrap_or(0.0);

    println!("tested speaker #{id} ({name})");
    println!("  held-out clips:   {}", g["trials"].as_i64().unwrap_or(0));
    println!("  cohort size:      {} impostors", v["cohort_size"].as_i64().unwrap_or(0));
    println!("  your voice:       mean {:.3}  std {:.3}", get(&g["mean"]), get(&g["std"]));
    println!(
        "  other voices:     mean {:.3}  std {:.3}  ({} trials)",
        get(&im["mean"]),
        get(&im["std"]),
        im["trials"].as_i64().unwrap_or(0)
    );
    println!(
        "  error rate (EER): {:.1}%  at sensitivity {:.3}",
        eer * 100.0,
        get(&v["eer_threshold"])
    );
    println!(
        "  strict setting:   {:.3}  (keeps other voices under {:.1}%)",
        get(&v["far_threshold"]),
        get(&v["target_far"]) * 100.0
    );
    println!(
        "  embed latency:    mean {:.0} ms  p50 {:.0}  p95 {:.0}  (n={})",
        get(&lat["mean"]),
        get(&lat["p50"]),
        get(&lat["p95"]),
        lat["count"].as_i64().unwrap_or(0)
    );
    let verdict = if eer < 0.02 {
        "excellent — your voice is easily told apart from others"
    } else if eer < 0.05 {
        "good — reliable in conditions like these recordings"
    } else if eer < 0.10 {
        "fair — enroll more or cleaner samples to improve it"
    } else {
        "weak — recognition may be unreliable; enroll more samples in your normal room"
    };
    println!("  verdict:          {verdict}");
    println!("  saved: calibration stored; `threshold = \"auto\"` will use it.");
}

// ---------------------------------------------------------------------
// `fono vocabulary …` — personal vocabulary (ADR 0037). Pure file
// edits validated through the same loader the pipeline uses; the
// daemon re-reads the file at each dictation start, so no reload IPC.
// ---------------------------------------------------------------------

fn vocabulary_cmd(paths: &Paths, action: VocabularyCmd) -> Result<()> {
    use fono_core::correction::{VocabularyEntry, VocabularyFile};
    let path = paths.vocabulary_file();
    match action {
        VocabularyCmd::List => {
            let file = VocabularyFile::load(&path)?;
            if let Err(e) = file.to_table() {
                println!("warning: {} is invalid ({e}); corrections are disabled", path.display());
            }
            if file.vocabulary.is_empty() {
                println!("no vocabulary entries ({})", path.display());
                println!("add one with: fono vocabulary add <wrong> <right>");
            } else {
                println!("personal vocabulary ({}):", path.display());
                for e in &file.vocabulary {
                    println!("  {} → {}", e.from.join(", "), e.to);
                }
            }
        }
        VocabularyCmd::Add { wrong, right } => {
            let mut file = VocabularyFile::load(&path)?;
            match file.vocabulary.iter_mut().find(|e| e.to == right) {
                Some(entry) => {
                    if !entry.from.iter().any(|f| f.eq_ignore_ascii_case(&wrong)) {
                        entry.from.push(wrong.clone());
                    }
                }
                None => {
                    file.vocabulary
                        .push(VocabularyEntry { from: vec![wrong.clone()], to: right.clone() });
                }
            }
            // Validate exactly as the pipeline loader will.
            if let Err(e) = file.to_table() {
                anyhow::bail!("refusing to save an invalid vocabulary: {e}");
            }
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            file.save(&path)?;
            println!("added: {wrong} → {right}");
            println!("takes effect on the next dictation (no restart needed)");
        }
        VocabularyCmd::Remove { wrong } => {
            let mut file = VocabularyFile::load(&path)?;
            let mut removed = false;
            for e in &mut file.vocabulary {
                let before = e.from.len();
                e.from.retain(|f| !f.eq_ignore_ascii_case(&wrong));
                removed |= e.from.len() != before;
            }
            file.vocabulary.retain(|e| !e.from.is_empty());
            if removed {
                file.save(&path)?;
                println!("removed: {wrong}");
            } else {
                println!("not found: {wrong}");
            }
        }
    }
    Ok(())
}

fn print_keys_list(secrets: &Secrets) {
    use fono_core::providers::{
        all_llm_backends, all_stt_backends, llm_key_env, llm_requires_key, stt_key_env,
        stt_requires_key,
    };
    println!("api keys (config + environment):");
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for b in all_stt_backends() {
        if !stt_requires_key(&b) {
            continue;
        }
        seen.insert(stt_key_env(&b).to_string());
    }
    for b in all_llm_backends() {
        if !llm_requires_key(&b) {
            continue;
        }
        seen.insert(llm_key_env(&b).to_string());
    }
    for name in seen {
        let from_secrets = secrets.keys.get(&name).cloned();
        let from_env = std::env::var(&name).ok();
        let v = from_secrets.or(from_env);
        match v {
            Some(val) => println!("  {name:<24} = {}", mask(&val)),
            None => println!("  {name:<24} = (unset)"),
        }
    }
    // Also print any extra keys not in the canonical set (e.g.,
    // user-added entries).
    for (k, v) in &secrets.keys {
        if !is_canonical_key(k) {
            println!("  {k:<24} = {} (custom)", mask(v));
        }
    }
}

fn is_canonical_key(name: &str) -> bool {
    use fono_core::providers::{all_llm_backends, all_stt_backends, llm_key_env, stt_key_env};
    all_stt_backends().iter().any(|b| stt_key_env(b) == name)
        || all_llm_backends().iter().any(|b| llm_key_env(b) == name)
}

/// Live-probe every configured API key in parallel and print a
/// reachability report, so `fono keys check` answers both "is it set
/// up?" and "does it actually work?" — surfacing expired/revoked keys
/// that a presence-only check would miss.
async fn print_keys_reachability(secrets: &Secrets) {
    use crate::key_probe::{all_key_envs, probe_keys, KeyReachability};

    // Only probe keys that are actually configured (in secrets.toml or
    // the environment); an unset key has nothing to verify.
    let envs: Vec<String> =
        all_key_envs().into_iter().filter(|e| secrets.resolve(e).is_some()).collect();

    println!("\nlive reachability:");
    if envs.is_empty() {
        println!("  (no API keys configured — add one with `fono keys add <NAME>`)");
        return;
    }

    println!("  probing {} key(s)…", envs.len());
    let results = probe_keys(&envs, secrets).await;

    let mut any_rejected = false;
    for name in &envs {
        let status = results.get(name).cloned().unwrap_or(KeyReachability::NoProbe);
        if status.is_rejected() {
            any_rejected = true;
        }
        let mark = match &status {
            KeyReachability::Valid => "ok  ",
            KeyReachability::Rejected(_) => "FAIL",
            KeyReachability::Unexpected(_) | KeyReachability::Unreachable(_) => "warn",
            KeyReachability::NoProbe => "  - ",
        };
        println!("  [{mark}] {name:<24} {}", status.summary());
    }
    if any_rejected {
        println!(
            "\nOne or more keys were rejected by their provider (expired, revoked, or \
             mistyped). Replace them with `fono keys add <NAME>`."
        );
    }
}

fn mask(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return "(empty)".to_string();
    }
    let n = trimmed.chars().count();
    if n <= 6 {
        return "*".repeat(n);
    }
    let head: String = trimmed.chars().take(3).collect();
    let tail: String =
        trimmed.chars().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{head}…{tail}")
}

fn prompt_for_secret(name: &str) -> Result<String> {
    use std::io::Write;
    eprint!("Enter value for {name}: ");
    std::io::stderr().flush().ok();
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    let trimmed = s.trim().to_string();
    if trimmed.is_empty() {
        anyhow::bail!("empty value; aborting");
    }
    Ok(trimmed)
}

/// Smoke-test the inject + clipboard delivery path. Bypasses STT/LLM
/// so users can quickly verify whether text can actually reach their
/// focused window or clipboard.
fn test_inject_cmd(text: &str, no_inject: bool, no_clipboard: bool) {
    use std::time::Instant;
    println!("Fono — test-inject");
    println!("Build: v{}", env!("CARGO_PKG_VERSION"));
    println!("Detected key-injector: {:?}", fono_inject::Injector::detect());
    println!("Text ({} chars): {text:?}", text.chars().count());
    println!();

    if no_inject {
        println!("[1/2] Skipping key injection (--no-inject)");
    } else {
        println!("[1/2] Trying key injection (5s for you to focus a text field)...");
        std::thread::sleep(std::time::Duration::from_secs(5));
        let started = Instant::now();
        match fono_inject::type_text_with_outcome(text) {
            Ok(fono_inject::InjectOutcome::Typed(b)) => {
                println!("      ✓ typed via {b} in {}ms", started.elapsed().as_millis());
            }
            Ok(fono_inject::InjectOutcome::Clipboard(t)) => {
                println!(
                    "      ↳ key injection failed; fell back to clipboard via {t} \
                     in {}ms (press Ctrl+V to paste)",
                    started.elapsed().as_millis()
                );
            }
            Err(e) => {
                println!("      ✗ inject + clipboard both failed: {e:#}");
            }
        }
        // This process exits soon; put any borrowed keycodes back first.
        fono_inject::settle_keymap();
    }

    if no_clipboard {
        println!("[2/2] Skipping clipboard copy (--no-clipboard)");
    } else {
        println!("[2/2] Forcing clipboard copy via every available tool...");
        println!("      DISPLAY         = {:?}", std::env::var("DISPLAY").ok());
        println!("      WAYLAND_DISPLAY = {:?}", std::env::var("WAYLAND_DISPLAY").ok());
        println!("      XDG_SESSION_TYPE= {:?}", std::env::var("XDG_SESSION_TYPE").ok());
        let started = Instant::now();
        let attempts = fono_inject::copy_to_clipboard_all(text);
        for a in &attempts {
            let mark = if a.success { "✓" } else { "✗" };
            println!("      {mark} {:<8} [{:<9}] {}", a.tool, a.target, a.detail);
        }
        let any_ok = attempts.iter().any(|a| a.success);
        println!(
            "      {} total in {}ms",
            if any_ok {
                "at least one tool wrote the clipboard"
            } else {
                "NO tool wrote the clipboard"
            },
            started.elapsed().as_millis()
        );
        if let Some((tool, readback)) = readback_clipboard() {
            let ok = readback.trim() == text;
            println!(
                "      readback: {} ({} bytes via {tool})",
                if ok { "MATCHES" } else { "DIFFERS" },
                readback.trim().len(),
            );
        } else if cfg!(target_os = "macos") {
            // pbpaste always ships with macOS; if it failed there is no
            // per-login pasteboard daemon (e.g. headless SSH session).
            println!("      readback: pbpaste failed (no pasteboard daemon in this session?)");
        } else {
            println!("      readback: no read-tool installed (install wl-paste or xclip)");
        }
    }
}

/// Best-effort readback of the system clipboard for verification.
/// Returns the tool used and its output; `None` when no read tool is
/// available. `pbpaste` ships with macOS, so on that platform readback
/// always works.
fn readback_clipboard() -> Option<(&'static str, String)> {
    use std::process::{Command, Stdio};
    let candidates: &[(&str, &[&str])] = &[
        ("pbpaste", &[]),
        ("wl-paste", &["--no-newline"]),
        ("xclip", &["-selection", "clipboard", "-o"]),
        ("xsel", &["--clipboard", "--output"]),
    ];
    for (tool, args) in candidates {
        let Ok(out) = Command::new(tool)
            .args(*args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .output()
        else {
            // Tool not installed or spawn failed — try the next one.
            continue;
        };
        if out.status.success() {
            return Some((tool, String::from_utf8_lossy(&out.stdout).to_string()));
        }
    }
    None
}

// ---------------------------------------------------------------------
// `fono update` — check and (optionally) self-replace the binary.
// ---------------------------------------------------------------------
#[allow(clippy::fn_params_excessive_bools)]
async fn update_cmd(
    check_only: bool,
    yes: bool,
    dry_run: bool,
    channel: &str,
    no_restart: bool,
    bin_dir: Option<std::path::PathBuf>,
) -> Result<()> {
    use fono_update::{apply_update, check, ApplyOpts, Channel, UpdateStatus};
    use std::io::Write;

    let chan = Channel::parse(channel).ok_or_else(|| {
        anyhow::anyhow!("unknown channel {channel:?}; try `stable` or `prerelease`")
    })?;

    let current = env!("CARGO_PKG_VERSION");
    let current_prefix = crate::variant::VARIANT.release_asset_prefix();
    println!("fono {current} — checking for updates on the {channel} channel…");
    let status = check(current, current_prefix, chan).await;
    match &status {
        UpdateStatus::UpToDate { .. } => {
            println!("up-to-date {current}");
            if check_only {
                std::process::exit(0);
            }
            return Ok(());
        }
        UpdateStatus::CheckFailed { error, .. } => {
            return Err(anyhow::anyhow!("update check failed: {error}"));
        }
        UpdateStatus::Available { info, .. } => {
            if info.is_variant_switch_only(current) {
                println!(
                    "GPU build available for v{} ({} MB) — same version, different variant",
                    info.version,
                    info.asset_size / 1_048_576
                );
            } else {
                println!(
                    "available {current}->{} ({} MB)",
                    info.version,
                    info.asset_size / 1_048_576
                );
            }
            println!("  asset:  {}", info.asset_name);
            println!("  notes:  {}", info.html_url);
            if check_only {
                std::process::exit(1);
            }
        }
    }
    let info = status.available().ok_or_else(|| anyhow::anyhow!("no update available"))?;

    if !yes {
        eprint!("Apply update now? [y/N] ");
        std::io::stderr().flush().ok();
        let mut s = String::new();
        std::io::stdin().read_line(&mut s)?;
        let confirmed = matches!(s.trim().to_ascii_lowercase().as_str(), "y" | "yes");
        if !confirmed {
            println!("aborted");
            return Ok(());
        }
    }

    let opts = ApplyOpts {
        dry_run,
        // Wave 2 Thread B: --bin-dir <path> overrides the autodetected
        // current_exe(). The is_package_managed refusal in apply_update
        // still fires for system paths regardless of the override.
        target_override: bin_dir.map(|d| d.join(if cfg!(windows) { "fono.exe" } else { "fono" })),
    };
    let outcome = apply_update(info, opts).await?;
    println!(
        "installed {} bytes (sha256={}) at {}",
        outcome.bytes,
        outcome.sha256,
        outcome.installed_at.display()
    );
    if let Some(bak) = outcome.backup_at.as_ref() {
        println!("previous binary kept at {}", bak.display());
    }
    if dry_run {
        println!("(dry-run; running binary unchanged)");
        return Ok(());
    }
    // macOS: swapping the binary broke the bundle's code signature;
    // re-seal with the same local identity so the TCC Accessibility
    // grant (keyed to the designated requirement) survives the update.
    // No-op on other platforms and for bare-binary installs.
    match crate::install::resign_after_update(&outcome.installed_at, Some(&info.version)) {
        Some(true) => println!("re-signed Fono.app (stable identity: permission grants preserved)"),
        Some(false) => println!(
            "warning: re-signed Fono.app ad-hoc — macOS may ask you to \
             re-enable the Accessibility permission once"
        ),
        None => {}
    }
    if no_restart {
        println!("restart fono to use the new binary");
        return Ok(());
    }
    println!("re-executing into new binary…");
    // `restart_in_place`'s Ok variant is `Infallible`; on success
    // execv replaces the process image and never returns. Pass the
    // post-update target path explicitly: `current_exe()` resolves
    // through `/proc/self/exe`, which on Linux still points at the
    // pre-rename inode (now at `<target>.bak`) — exec'ing that runs
    // the OLD binary and the update appears to silently fail.
    let Err(e) = fono_update::restart_in_place(&outcome.installed_at);
    Err(e)
}

// ---------------------------------------------------------------------
// `fono record --live` and `fono test-overlay`. Both are only fully
// functional when the binary was built with `--features interactive`;
// the slim build provides stubs that print a helpful hint.
// ---------------------------------------------------------------------

#[cfg(not(feature = "interactive"))]
async fn record_cmd_live(
    _paths: &Paths,
    _config: &fono_core::Config,
    _secrets: &fono_core::Secrets,
    _max_seconds: u64,
    _no_inject: bool,
) -> Result<()> {
    Err(anyhow::anyhow!(
        "live mode requires the `interactive` cargo feature; rebuild with \
         `cargo build --features interactive`"
    ))
}

#[cfg(not(feature = "interactive"))]
fn test_overlay_cmd() {
    println!(
        "test-overlay: this binary was built without the `interactive` cargo feature.\n\
         Rebuild with `cargo build --features interactive` to exercise the real \
         winit+softbuffer overlay."
    );
}

#[cfg(feature = "interactive")]
#[allow(clippy::too_many_lines)]
async fn record_cmd_live(
    paths: &Paths,
    config: &fono_core::Config,
    _secrets: &fono_core::Secrets,
    max_seconds: u64,
    no_inject: bool,
) -> Result<()> {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use fono_audio::{AudioCapture, CaptureConfig};
    use fono_core::config::SttBackend;
    use fono_overlay::RealOverlay;
    use fono_stt::StreamingStt;

    use crate::live::{LiveSession, Pump};

    // `fono record --live` is local-only: it needs the `StreamingStt` impl,
    // which only the embedded whisper backend provides.
    if !matches!(config.stt.backend, SttBackend::Local) {
        return Err(anyhow::anyhow!(
            "`fono record --live` only supports the local whisper backend; \
             active backend is {:?}. Run `fono use stt local` first.",
            config.stt.backend
        ));
    }

    // Build WhisperLocal directly so we get the StreamingStt impl
    // (the generic `build_stt` factory returns `Arc<dyn SpeechToText>`,
    // which doesn't expose the streaming method).
    let model = &config.stt.local.model;
    let (info, quant) = crate::models::resolve_local_stt(model, &config.stt.local.quantization)?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "local whisper model {model:?} is not in the registry — run \
                 `fono models list` to see available names"
            )
        })?;
    let model_path =
        paths.whisper_models_dir().join(fono_stt::ModelRegistry::filename(info.name, quant));
    if !model_path.exists() {
        return Err(anyhow::anyhow!(
            "local whisper model {model:?} ({quant}) not found at {} — \
             run `fono models install {model}`",
            model_path.display()
        ));
    }
    let stt: Arc<dyn StreamingStt> =
        Arc::new(fono_stt::whisper_local::WhisperLocal::new(model_path));

    // Open the overlay; tolerate failure gracefully (headless / hostile compositor).
    let overlay = match RealOverlay::spawn(fono_core::config::WaveformStyle::Transcript) {
        Ok(h) => Some(h),
        Err(e) => {
            eprintln!("fono record --live: overlay unavailable ({e:#}); continuing without it");
            None
        }
    };

    let cap_cfg = CaptureConfig {
        target_sample_rate: 16_000, // streaming pipeline operates at 16 kHz
        ..CaptureConfig::default()
    };
    let cap = AudioCapture::new(cap_cfg.clone());
    let handle = cap.start().context("start audio capture")?;
    eprintln!(
        "fono record --live: capturing from default input ({} Hz). Press Ctrl-C or wait \
         {max_seconds}s to stop.",
        cap_cfg.target_sample_rate
    );

    // Capture loop: record, then replay through the streaming pipeline.
    // Not a true real-time push (that is the daemon's `live` path), but it
    // exercises the full streaming code path below.
    let started = Instant::now();
    let max = if max_seconds == 0 {
        Duration::from_secs(60 * 60)
    } else {
        Duration::from_secs(max_seconds)
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            eprintln!("fono record --live: stopped by Ctrl-C");
        }
        () = tokio::time::sleep(max) => {
            eprintln!("fono record --live: hit {max_seconds}s timeout");
        }
    }
    let elapsed = started.elapsed();
    let pcm = {
        let buf = handle.buffer.lock().expect("buffer mutex");
        buf.samples().to_vec()
    };
    drop(handle);
    eprintln!(
        "fono record --live: captured {} samples ({} ms); running streaming STT…",
        pcm.len(),
        elapsed.as_millis()
    );

    // Replay the captured PCM through the streaming pipeline in
    // ~30 ms chunks so the preview/finalize lanes still exercise their
    // full code path.
    //
    // The receiver is taken from the pump *before* the run task is
    // spawned and *before* the first push, so the broadcast channel
    // has a live subscriber for every frame and nothing is lost.
    let mut pump = Pump::new(fono_audio::StreamConfig::default());
    let frame_rx = pump.take_receiver()?;
    let session =
        LiveSession::new(Arc::clone(&stt), cap_cfg.target_sample_rate).with_language(match config
            .general
            .languages
            .as_slice()
        {
            [] => None,
            [single] => Some(single.clone()),
            _ => None,
        });
    let session =
        if let Some(o) = overlay.as_ref() { session.with_overlay(o.clone()) } else { session };

    let task = tokio::spawn(session.run(frame_rx, fono_core::QualityFloor::Max));

    let chunk = (cap_cfg.target_sample_rate as usize / 1000) * 30; // 30 ms
    for window in pcm.chunks(chunk.max(1)) {
        pump.push(window);
        // Yield so the run task can drain the broadcast buffer between
        // pushes; otherwise a long replay can outpace the channel
        // capacity (default 64 frames).
        tokio::task::yield_now().await;
    }
    pump.finish();
    drop(pump);

    let transcript = task.await??;

    if let Some(o) = overlay.as_ref() {
        o.shutdown();
    }

    let final_text = transcript.committed.trim().to_string();
    if final_text.is_empty() {
        eprintln!("fono record --live: streaming STT returned empty text");
        return Ok(());
    }
    println!("{final_text}");
    if !no_inject {
        if let Err(e) = fono_inject::type_text(&final_text) {
            eprintln!("fono record --live: inject failed: {e:#}");
        }
    }
    Ok(())
}

#[cfg(feature = "interactive")]
fn test_overlay_cmd() {
    use std::time::Duration;

    use fono_overlay::{OverlayState, RealOverlay};

    println!("fono test-overlay: spawning real overlay window…");
    let handle = match RealOverlay::spawn(fono_core::config::WaveformStyle::default()) {
        Ok(h) => h,
        Err(e) => {
            println!("test-overlay: overlay failed to spawn: {e:#}");
            return;
        }
    };
    println!("[1/4] Recording (red), 1s");
    handle.set_state(OverlayState::Recording { db: -20 });
    std::thread::sleep(Duration::from_secs(1));
    println!("[2/4] LiveDictating with sample text (blue), 1s");
    handle.set_state(OverlayState::LiveDictating);
    handle.update_text("Hello from fono live mode");
    std::thread::sleep(Duration::from_secs(1));
    println!("[3/4] Processing (amber), 1s");
    handle.set_state(OverlayState::Processing);
    std::thread::sleep(Duration::from_secs(1));
    // Text-only assistant reply (no TTS): a long reply the panel shows
    // once, tail-following the newest line with a pixel-smooth scroll as
    // it "streams" in — exactly like a real turn. We feed it word by
    // word so you can watch the panel glide to keep up, then hold.
    println!("[4/4] AssistantReading — long reply streaming + tail-scroll (teal)");
    handle.set_state(OverlayState::AssistantReading);
    let reply = "This is a text-only assistant reply, shown on screen because no TTS \
         backend is configured. It is deliberately long so it overflows the \
         panel and has to scroll. As it streams in, the panel smoothly follows \
         the newest line — it is shown exactly once, while it arrives, with no \
         second pass. In the real assistant it then holds the last screenful \
         long enough to finish reading and dismisses on Escape. And this \
         closing sentence is the very bottom of the reply — if you can read \
         this, the tail-scroll kept up to the end.";
    let mut acc = String::new();
    for word in reply.split_inclusive(' ') {
        acc.push_str(word);
        handle.update_text(acc.clone());
        std::thread::sleep(Duration::from_millis(60));
    }
    // Hold the final screenful, as the real turn does.
    std::thread::sleep(Duration::from_secs(3));
    println!("test-overlay: shutting down");
    handle.shutdown();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_assistant_languages_put_the_voice_assistant_first_and_english_last() {
        assert_eq!(
            order_home_assistant_languages(Some("en"), Some("ro"), &["ro", "de-CH"]),
            vec!["ro", "en", "de"]
        );
        assert_eq!(order_home_assistant_languages(Some("pt-BR"), None, &[]), vec!["pt", "en"]);
        assert_eq!(language_list(" RO, en ,,ro".split(',')), vec!["ro", "en"]);
    }

    #[test]
    fn home_assistant_tools_are_added_once() {
        let mut cfg = Config::default();
        let url = "http://supervisor/core/api/mcp";
        assert!(add_home_assistant_tools(&mut cfg, url));
        assert!(cfg.assistant.tools.enabled);
        assert_eq!(cfg.assistant.tools.mcp[0].token_ref(), "HOME_ASSISTANT_TOKEN");
        // A repeat, or a user who later turned tools off, is left alone.
        cfg.assistant.tools.enabled = false;
        assert!(!add_home_assistant_tools(&mut cfg, &format!("{url}/")));
        assert!(!cfg.assistant.tools.enabled);
        assert_eq!(cfg.assistant.tools.mcp.len(), 1);
    }

    /// Every directive string produced by `Verbosity::as_filter`
    /// must round-trip through `tracing_subscriber::filter::Targets`
    /// because that is what `init_tracing` parses at startup. This
    /// guards against the directive-format regressions we used to
    /// not catch — most notably `llama-cpp-2=error` (hyphenated
    /// target name) and the bare-level default token at either end
    /// of the comma-separated list.
    /// Regression: switching the TTS backend used to leave
    /// `cfg.tts.voice` untouched, so a Cartesia UUID or an OpenAI
    /// "alloy" leaked into Groq and produced a 400 ("voice must be one
    /// of [autumn diana hannah …]"). The switch now resets the voice
    /// to the new backend's catalogue default (or empty for Wyoming /
    /// None) so each provider gets a voice it actually accepts.
    #[test]
    fn set_active_tts_resets_voice_to_new_backend_default() {
        use fono_core::config::TtsBackend;

        // Start on Cartesia with its default UUID voice.
        let mut cfg = Config::default();
        set_active_tts(&mut cfg, TtsBackend::Cartesia, None);
        let cartesia_voice = cfg.tts.voice.clone();
        assert!(!cartesia_voice.is_empty(), "Cartesia catalogue must define a default voice");

        // Switching to Groq must drop the Cartesia UUID and pick up a
        // Groq-valid voice from the catalogue.
        set_active_tts(&mut cfg, TtsBackend::Groq, None);
        assert_ne!(cfg.tts.voice, cartesia_voice, "voice from previous provider must not leak");
        assert!(!cfg.tts.voice.is_empty(), "Groq catalogue must define a default voice");

        // Switching to Wyoming has no catalogue entry — clear so the
        // server picks its own default.
        set_active_tts(&mut cfg, TtsBackend::Wyoming, None);
        assert!(cfg.tts.voice.is_empty(), "Wyoming switch must clear stale cloud voice");
    }

    #[test]
    fn verbosity_filters_parse_as_targets() {
        use tracing_subscriber::filter::Targets;
        for v in [Verbosity::Quiet, Verbosity::Info, Verbosity::Debug, Verbosity::Trace] {
            let s = v.as_filter();
            s.parse::<Targets>()
                .unwrap_or_else(|e| panic!("Verbosity::{v:?} filter {s:?} failed to parse: {e}"));
        }
    }

    /// `fono speak` takes the text as arguments, quoted or not, with
    /// the same options as `fono speak stream`.
    #[test]
    fn speak_parses_text_and_options() {
        use clap::Parser as _;
        let parse = |args: &[&str]| match Cli::try_parse_from(args).expect("must parse").cmd {
            Some(Cmd::Speak { action, text, opts }) => (action, text.join(" "), opts),
            other => panic!("expected Speak, got {other:?}"),
        };
        let (action, text, opts) =
            parse(&["fono", "speak", "Haideți la masă", "--lang", "ro", "--voice", "female 1"]);
        assert!(action.is_none());
        assert_eq!(text, "Haideți la masă");
        assert_eq!(opts.lang.as_deref(), Some("ro"));
        assert_eq!(opts.voice.as_deref(), Some("female 1"));
        assert!(opts.out.is_none());

        let (_, text, opts) = parse(&["fono", "speak", "--out", "a.wav", "Haideți", "la", "masă"]);
        assert_eq!(text, "Haideți la masă");
        assert_eq!(opts.out.as_deref(), Some(std::path::Path::new("a.wav")));

        // No text: stdin. `stream` keeps working and takes the same options.
        let (action, text, opts) = parse(&["fono", "speak"]);
        assert!(action.is_none() && text.is_empty() && opts.lang.is_none());
        let (action, text, _) = parse(&["fono", "speak", "stream", "--lang", "ro", "--out", "x/"]);
        assert!(text.is_empty());
        match action {
            Some(SpeakCmd::Stream { opts }) => assert_eq!(opts.lang.as_deref(), Some("ro")),
            None => panic!("expected the stream subcommand"),
        }
    }

    /// `fono summarize` raw-text mode: all field flags land in
    /// the right payload slots and `--json` stays off by default.
    #[test]
    fn summarize_parses_raw_mode_flags() {
        use clap::Parser as _;
        let cli = Cli::try_parse_from([
            "fono",
            "summarize",
            "--sender",
            "Mihai",
            "--chat",
            "Backend Alerts",
            "--source",
            "chat-cli",
            "--instructions",
            "Mention urgency.",
            "--voice",
            "alloy",
            "--silent",
        ])
        .expect("raw-mode flags must parse");
        match cli.cmd {
            Some(Cmd::Summarize { json, sender, chat, source, instructions, voice, silent }) => {
                assert!(!json);
                assert!(silent);
                assert_eq!(sender.as_deref(), Some("Mihai"));
                assert_eq!(chat.as_deref(), Some("Backend Alerts"));
                assert_eq!(source.as_deref(), Some("chat-cli"));
                assert_eq!(instructions.as_deref(), Some("Mention urgency."));
                assert_eq!(voice.as_deref(), Some("alloy"));
            }
            other => panic!("expected Summarize, got {other:?}"),
        }
    }

    /// `fono summarize --json`: JSON mode parses with no field
    /// flags and all overrides default to off/None.
    #[test]
    fn summarize_parses_json_mode() {
        use clap::Parser as _;
        let cli =
            Cli::try_parse_from(["fono", "summarize", "--json"]).expect("json mode must parse");
        match cli.cmd {
            Some(Cmd::Summarize { json, sender, chat, source, instructions, voice, silent }) => {
                assert!(json);
                assert!(!silent);
                assert!(sender.is_none());
                assert!(chat.is_none());
                assert!(source.is_none());
                assert!(instructions.is_none());
                assert!(voice.is_none());
            }
            other => panic!("expected Summarize, got {other:?}"),
        }
    }
}
