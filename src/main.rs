/// Like `println!`, but never panics when stdout is closed (e.g. `| head`).
/// On a broken pipe the process exits quietly with status 0, matching the
/// usual behaviour of Unix CLI tools; other write errors exit with status 1.
macro_rules! outln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        if let Err(e) = writeln!(std::io::stdout().lock(), $($arg)*) {
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                std::process::exit(0);
            }
            eprintln!("error: writing to stdout: {e}");
            std::process::exit(1);
        }
    }};
}

mod capture;
mod connection;
mod input;
mod mcp;
mod monitor;
mod output;
mod state;
mod toplevels;
mod types;
mod workspaces;

// Re-export at crate root so `crate::Error` / `crate::OutputFormat` resolve
// everywhere (all submodules use `crate::Error` and `crate::OutputFormat`).
pub use types::{Error, OutputFormat};

use clap::{Parser, Subcommand};
use std::io::{self, BufWriter};

#[derive(Parser, Debug)]
#[command(
    name = "cosmicmsg",
    version,
    about = "Query and control the COSMIC desktop",
    long_about = "cosmicmsg communicates with the COSMIC desktop via Wayland protocols \
                  to query and control workspaces, windows, and outputs."
)]
pub struct Cli {
    /// Output raw JSON (machine-readable, compact)
    #[arg(short, long, conflicts_with = "pretty")]
    pub json: bool,

    /// Output pretty-printed JSON
    #[arg(short, long, conflicts_with = "json")]
    pub pretty: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// List all connected outputs
    GetOutputs,

    /// List all workspaces with their state
    GetWorkspaces,

    /// List all open windows (toplevels) with their state
    GetToplevels,

    /// Show a tree of outputs → workspaces → windows
    GetTree,

    /// Subscribe to compositor events and print them as they arrive.
    ///
    /// Prints one JSON object per line (ndjson). Runs until interrupted (Ctrl-C).
    /// Event types: workspace-added, workspace-updated, workspace-removed,
    ///              window-opened, window-updated, window-closed
    Subscribe,

    /// Screen/window/workspace capture
    #[command(subcommand)]
    Capture(CaptureCommand),

    /// Workspace management commands
    #[command(subcommand)]
    Workspace(WorkspaceCommand),

    /// Window management commands
    #[command(subcommand)]
    Window(WindowCommand),

    /// Start a cosmicmsg MCP server over stdio (MCP spec 2026-07-28)
    Serve,

    /// Remote input via the XDG Remote Desktop portal
    ///
    /// The first invocation shows a system permission dialog. Subsequent
    /// invocations reuse the saved restore token and proceed silently.
    #[command(subcommand)]
    Input(input::InputCommand),
}

#[derive(Subcommand, Debug)]
pub enum CaptureCommand {
    /// Capture an output (monitor) to a PNG file or stdout
    Output {
        /// Output name (e.g. DP-1). Defaults to the first output.
        #[arg(short, long)]
        output: Option<String>,
        /// Write PNG to this file path instead of stdout
        #[arg(short = 'f', long)]
        file: Option<String>,
        /// Paint the cursor onto the captured image
        #[arg(long)]
        cursor: bool,
        /// Scale factor: 0.0–1.0 or percentage (e.g. 0.5 or 50%)
        #[arg(short, long)]
        scale: Option<String>,
    },
    /// Capture a window to a PNG file or stdout
    Window {
        /// Window title, app-id, or identifier (substring match)
        selector: String,
        /// Write PNG to this file path instead of stdout
        #[arg(short = 'f', long)]
        file: Option<String>,
        /// Paint the cursor onto the captured image
        #[arg(long)]
        cursor: bool,
        /// Scale factor: 0.0–1.0 or percentage (e.g. 0.5 or 50%)
        #[arg(short, long)]
        scale: Option<String>,
    },
    /// Capture a workspace to a PNG file or stdout
    Workspace {
        /// Workspace name or id
        workspace: String,
        /// Write PNG to this file path instead of stdout
        #[arg(short = 'f', long)]
        file: Option<String>,
        /// Paint the cursor onto the captured image
        #[arg(long)]
        cursor: bool,
        /// Scale factor: 0.0–1.0 or percentage (e.g. 0.5 or 50%)
        #[arg(short, long)]
        scale: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum WorkspaceCommand {
    /// Switch to a workspace (name, id, "active", or OUTPUT:NAME such as DP-1:2)
    Activate { workspace: String },
    /// Rename a workspace
    Rename { workspace: String, new_name: String },
    /// Get the tiling state of a workspace (or the active workspace if omitted)
    GetTiling {
        /// Workspace name or id. Defaults to the currently active workspace.
        workspace: Option<String>,
    },
    /// Enable or disable tiling on a specific workspace
    SetTiling {
        /// Workspace name or id, or "active" to target the currently active workspace
        workspace: String,
        /// enabled or disabled
        state: workspaces::TilingArg,
    },
    /// Set the tiling default for all workspaces that have never had any windows.
    /// Mirrors the "new workspace" behavior toggle in the tiling applet.
    SetTilingDefault {
        /// enabled or disabled
        state: workspaces::TilingArg,
    },
    /// Pin a workspace (make it persistent across outputs)
    Pin { workspace: String },
    /// Unpin a workspace
    Unpin { workspace: String },
    /// Move a workspace to be before another workspace
    MoveBefore { workspace: String, before: String },
    /// Move a workspace to be after another workspace
    MoveAfter { workspace: String, after: String },
}

#[derive(Subcommand, Debug)]
pub enum WindowCommand {
    /// Activate (focus) a window
    Activate { selector: String },
    /// Close a window
    Close { selector: String },
    /// Maximize a window
    Maximize { selector: String },
    /// Unmaximize a window
    Unmaximize { selector: String },
    /// Minimize a window
    Minimize { selector: String },
    /// Unminimize a window
    Unminimize { selector: String },
    /// Fullscreen a window
    Fullscreen { selector: String },
    /// Exit fullscreen on a window
    Unfullscreen { selector: String },
    /// Make a window sticky (visible on all workspaces)
    SetSticky { selector: String },
    /// Remove sticky from a window
    UnsetSticky { selector: String },
    /// Move a window to a workspace
    MoveToWorkspace { selector: String, workspace: String },
}

fn main() {
    let cli = Cli::parse();

    let format = if cli.json {
        OutputFormat::Json
    } else if cli.pretty {
        OutputFormat::PrettyJson
    } else {
        OutputFormat::Human
    };

    if let Err(e) = run(cli.command, format) {
        eprintln!("error: {e}");
        std::process::exit(match e {
            Error::Connect(_) => 1,
            Error::ProtocolNotAvailable(_) => 2,
            Error::NotFound(_) => 3,
            Error::AmbiguousMatch(_) => 4,
            Error::Other(_) => 5,
        });
    }
}

fn run(command: Command, format: OutputFormat) -> Result<(), Error> {
    match command {
        Command::GetOutputs => {
            let (state, _eq) = connection::collect_state()?;
            output::cmd_get_outputs(&state, format);
        }
        Command::GetWorkspaces => {
            let (state, _eq) = connection::collect_state()?;
            workspaces::cmd_get_workspaces(&state, format);
        }
        Command::GetToplevels => {
            let (state, _eq) = connection::collect_state()?;
            toplevels::cmd_get_toplevels(&state, format);
        }
        Command::GetTree => {
            let (state, _eq) = connection::collect_state()?;
            output::cmd_get_tree(&state, format);
        }
        Command::Subscribe => {
            connection::run_monitor(format)?;
        }
        Command::Capture(cap_cmd) => {
            run_capture(cap_cmd)?;
        }
        Command::Workspace(ws_cmd) => {
            let (state, mut eq) = connection::collect_state()?;
            cmd_workspace(&state, &mut eq, ws_cmd)?;
        }
        Command::Window(win_cmd) => {
            let (mut state, mut eq) = connection::collect_state()?;
            cmd_window(&mut state, &mut eq, win_cmd)?;
        }
        Command::Input(cmd) => {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| Error::Other(e.to_string()))?
                .block_on(input::dispatch(cmd))
                .map_err(|e| Error::Other(e.to_string()))?;
        }
        Command::Serve => {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|e| Error::Other(e.to_string()))?
                .block_on(mcp::serve())
                .map_err(|e| Error::Other(e.to_string()))?;
        }
    }
    Ok(())
}

fn run_capture(cmd: CaptureCommand) -> Result<(), Error> {
    use cosmic_client_toolkit::screencopy::CaptureSource;

    let (mut state, mut eq) = connection::collect_state()?;

    let (source, file, with_cursor, scale_str) = match cmd {
        CaptureCommand::Output {
            output,
            file,
            cursor,
            scale,
        } => {
            let wl_output = match &output {
                Some(name) => state
                    .output_state
                    .outputs()
                    .find(|o| {
                        state
                            .output_state
                            .info(o)
                            .and_then(|i| i.name.clone())
                            .as_deref()
                            == Some(name.as_str())
                    })
                    .ok_or_else(|| Error::NotFound(format!("output '{}'", name.as_str())))?,
                None => state
                    .output_state
                    .outputs()
                    .next()
                    .ok_or_else(|| Error::NotFound("no outputs available".into()))?,
            };
            (CaptureSource::Output(wl_output), file, cursor, scale)
        }
        CaptureCommand::Window {
            selector,
            file,
            cursor,
            scale,
        } => {
            let info = toplevels::resolve_toplevel_pub(&state, &selector)?;
            let handle = info.foreign_toplevel.clone();
            (CaptureSource::Toplevel(handle), file, cursor, scale)
        }
        CaptureCommand::Workspace {
            workspace,
            file,
            cursor,
            scale,
        } => {
            let ws = workspaces::resolve_workspace_pub(&state, &workspace)?;
            let handle = ws.handle.clone();
            (CaptureSource::Workspace(handle), file, cursor, scale)
        }
    };

    // Parse scale factor: accepts "0.5", "50%", "2x", etc.
    let scale = scale_str.as_deref().map(parse_scale).transpose()?;

    let mut out: Box<dyn std::io::Write> = match &file {
        Some(path) => Box::new(BufWriter::new(
            std::fs::File::create(path)
                .map_err(|e| Error::Other(format!("cannot create file '{path}': {e}")))?,
        )),
        None => Box::new(BufWriter::new(io::stdout())),
    };

    capture::capture_to_png(&mut state, &mut eq, source, &mut *out, with_cursor, scale)?;

    if let Some(path) = &file {
        eprintln!("saved to {path}");
    }

    Ok(())
}

/// Parse a scale string into a positive float.
/// Accepts: "0.5", "50%", "2x", "2X", "200%"
fn parse_scale(s: &str) -> Result<f64, Error> {
    let s = s.trim();
    let v: f64 = if let Some(pct) = s.strip_suffix('%') {
        pct.trim()
            .parse::<f64>()
            .map_err(|_| Error::Other(format!("invalid scale '{s}'")))?
            / 100.0
    } else if let Some(mult) = s.strip_suffix('x').or_else(|| s.strip_suffix('X')) {
        mult.trim()
            .parse::<f64>()
            .map_err(|_| Error::Other(format!("invalid scale '{s}'")))?
    } else {
        s.parse::<f64>()
            .map_err(|_| Error::Other(format!("invalid scale '{s}'")))?
    };
    if !v.is_finite() || v <= 0.0 {
        return Err(Error::Other(format!(
            "scale must be a positive number, got {s}"
        )));
    }
    Ok(v)
}

// ── CLI command dispatchers (use WorkspaceCommand / WindowCommand enums) ───────
//
// These delegate to the same functions the MCP server uses, so behaviour
// (selector resolution, commit/flush) stays identical between the two.

fn cmd_workspace(
    state: &state::AppData,
    eq: &mut wayland_client::EventQueue<state::AppData>,
    cmd: WorkspaceCommand,
) -> Result<(), Error> {
    use workspaces::*;

    match cmd {
        WorkspaceCommand::Activate { workspace } => workspace_activate(state, eq, &workspace),
        WorkspaceCommand::Rename {
            workspace,
            new_name,
        } => workspace_rename(state, eq, &workspace, &new_name),
        WorkspaceCommand::GetTiling { workspace } => {
            let ws = resolve_workspace_pub(state, workspace.as_deref().unwrap_or("active"))?;
            let tiling = workspace_to_json(ws, state)
                .tiling
                .unwrap_or_else(|| "unknown".into());
            match workspace_output_name(state, ws) {
                Some(o) => outln!("{o}:{}: tiling={tiling}", ws.name),
                None => outln!("{}: tiling={tiling}", ws.name),
            }
            Ok(())
        }
        WorkspaceCommand::SetTiling {
            workspace,
            state: tiling_arg,
        } => workspace_set_tiling(
            state,
            eq,
            &workspace,
            matches!(tiling_arg, TilingArg::Enabled),
        ),
        WorkspaceCommand::SetTilingDefault { state: tiling_arg } => {
            let changed =
                workspace_set_tiling_default(state, eq, matches!(tiling_arg, TilingArg::Enabled))?;
            eprintln!("set tiling default on {changed} empty workspace(s)");
            Ok(())
        }
        WorkspaceCommand::Pin { workspace } => workspace_pin(state, eq, &workspace),
        WorkspaceCommand::Unpin { workspace } => workspace_unpin(state, eq, &workspace),
        WorkspaceCommand::MoveBefore { workspace, before } => {
            workspace_move_before(state, eq, &workspace, &before)
        }
        WorkspaceCommand::MoveAfter { workspace, after } => {
            workspace_move_after(state, eq, &workspace, &after)
        }
    }
}

fn cmd_window(
    state: &mut state::AppData,
    eq: &mut wayland_client::EventQueue<state::AppData>,
    cmd: WindowCommand,
) -> Result<(), Error> {
    use toplevels::*;

    match cmd {
        WindowCommand::Activate { selector } => window_activate(state, eq, &selector),
        WindowCommand::Close { selector } => window_close(state, eq, &selector),
        WindowCommand::Maximize { selector } => window_maximize(state, eq, &selector),
        WindowCommand::Unmaximize { selector } => window_unmaximize(state, eq, &selector),
        WindowCommand::Minimize { selector } => window_minimize(state, eq, &selector),
        WindowCommand::Unminimize { selector } => window_unminimize(state, eq, &selector),
        WindowCommand::Fullscreen { selector } => window_fullscreen(state, eq, &selector),
        WindowCommand::Unfullscreen { selector } => window_unfullscreen(state, eq, &selector),
        WindowCommand::SetSticky { selector } => window_set_sticky(state, eq, &selector),
        WindowCommand::UnsetSticky { selector } => window_unset_sticky(state, eq, &selector),
        WindowCommand::MoveToWorkspace {
            selector,
            workspace,
        } => window_move_to_workspace(state, eq, &selector, &workspace),
    }
}
