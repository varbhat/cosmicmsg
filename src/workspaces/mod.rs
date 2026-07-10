use crate::{Error, OutputFormat, state::AppData};
use clap::ValueEnum;
use cosmic_client_toolkit::workspace::Workspace;
use cosmic_protocols::workspace::v2::client::zcosmic_workspace_handle_v2;
use serde::Serialize;
use wayland_client::{Proxy, WEnum};
use wayland_protocols::ext::workspace::v1::client::ext_workspace_handle_v1;
#[derive(Debug, Clone, ValueEnum)]
pub enum TilingArg {
    Enabled,
    Disabled,
}

#[derive(Serialize)]
pub struct WorkspaceJson {
    pub name: String,
    pub id: Option<String>,
    pub coordinates: Vec<u32>,
    pub active: bool,
    pub urgent: bool,
    pub hidden: bool,
    pub pinned: bool,
    pub tiling: Option<String>,
    pub output: Option<String>,
    pub group_id: String,
}

pub fn workspace_to_json(ws: &Workspace, state: &AppData) -> WorkspaceJson {
    let active = ws.state.contains(ext_workspace_handle_v1::State::Active);
    let urgent = ws.state.contains(ext_workspace_handle_v1::State::Urgent);
    let hidden = ws.state.contains(ext_workspace_handle_v1::State::Hidden);
    let pinned = ws
        .cosmic_state
        .contains(zcosmic_workspace_handle_v2::State::Pinned);

    let tiling = ws.tiling.as_ref().map(|t| match t {
        WEnum::Value(zcosmic_workspace_handle_v2::TilingState::TilingEnabled) => {
            "enabled".to_string()
        }
        WEnum::Value(zcosmic_workspace_handle_v2::TilingState::FloatingOnly) => {
            "disabled".to_string()
        }
        _ => "unknown".to_string(),
    });

    let output = workspace_output_name(state, ws);

    let group_id = state
        .workspace_state
        .workspace_groups()
        .find(|g| g.workspaces.contains(&ws.handle))
        .map(|g| g.handle.id().to_string())
        .unwrap_or_default();

    WorkspaceJson {
        name: ws.name.clone(),
        id: ws.id.clone(),
        coordinates: ws.coordinates.clone(),
        active,
        urgent,
        hidden,
        pinned,
        tiling,
        output,
        group_id,
    }
}

pub fn cmd_get_workspaces(state: &AppData, format: OutputFormat) {
    let mut workspaces: Vec<WorkspaceJson> = state
        .workspace_state
        .workspaces()
        .map(|ws| workspace_to_json(ws, state))
        .collect();

    // Sort by group then coordinates
    workspaces.sort_by(|a, b| {
        a.group_id
            .cmp(&b.group_id)
            .then(a.coordinates.cmp(&b.coordinates))
    });

    match format {
        OutputFormat::Json => {
            outln!("{}", serde_json::to_string(&workspaces).unwrap());
        }
        OutputFormat::PrettyJson => {
            outln!("{}", serde_json::to_string_pretty(&workspaces).unwrap());
        }
        OutputFormat::Human => {
            for ws in &workspaces {
                let active = if ws.active { " *" } else { "" };
                let pinned = if ws.pinned { " [pinned]" } else { "" };
                let tiling = ws
                    .tiling
                    .as_deref()
                    .map(|t| format!(" [tiling: {t}]"))
                    .unwrap_or_default();
                let output = ws
                    .output
                    .as_deref()
                    .map(|o| format!(" on {o}"))
                    .unwrap_or_default();
                outln!("{}{}{}{}{}", ws.name, active, pinned, tiling, output);
            }
        }
    }
}

// ── Workspace resolution ──────────────────────────────────────────────────────

/// Find a workspace by selector. Public wrapper used by other modules.
///
/// Selector forms:
///   - `NAME` / `ID`          — e.g. `1`, `Web`
///   - `OUTPUT:NAME` / `OUTPUT:ID` — e.g. `DP-1:1`, restricts to one output
///   - `active` (or `OUTPUT:active`) — the active workspace
///
/// With several outputs, every output usually has its own "1", "2", ….
/// When an unqualified selector matches workspaces on more than one output,
/// the one on the focused output (the output holding the focused window) wins.
pub fn resolve_workspace_pub<'a>(
    state: &'a AppData,
    selector: &str,
) -> Result<&'a Workspace, Error> {
    resolve_workspace(state, selector)
}

/// Name of the output a workspace lives on (first output of its group).
pub fn workspace_output_name(state: &AppData, ws: &Workspace) -> Option<String> {
    state
        .workspace_state
        .workspace_groups()
        .find(|g| g.workspaces.contains(&ws.handle))
        .and_then(|g| g.outputs.first())
        .and_then(|o| state.output_state.info(o))
        .and_then(|info| info.name)
}

/// The output that currently has keyboard focus, approximated by the output
/// of the activated (focused) window. `None` if no window is focused.
fn focused_output_name(state: &AppData) -> Option<String> {
    use cosmic_protocols::toplevel_info::v1::client::zcosmic_toplevel_handle_v1::State;
    state
        .toplevel_info_state
        .toplevels()
        .find(|t| t.state.contains(&State::Activated))
        .and_then(|t| t.output.iter().next())
        .and_then(|o| state.output_state.info(o))
        .and_then(|info| info.name)
}

/// `OUTPUT:NAME` label used in messages so the user can copy a precise selector.
fn qualified_name(state: &AppData, ws: &Workspace) -> String {
    match workspace_output_name(state, ws) {
        Some(o) => format!("{o}:{}", ws.name),
        None => ws.name.clone(),
    }
}

fn is_active(ws: &Workspace) -> bool {
    ws.state.contains(ext_workspace_handle_v1::State::Active)
}

/// Split `OUTPUT:REST` if OUTPUT names a connected output.
/// Otherwise the whole string is the selector (workspace names may contain ':').
fn split_output_prefix<'s>(state: &AppData, selector: &'s str) -> (Option<String>, &'s str) {
    if let Some((out, rest)) = selector.split_once(':') {
        let known = state
            .output_state
            .outputs()
            .filter_map(|o| state.output_state.info(&o).and_then(|i| i.name))
            .any(|n| n.eq_ignore_ascii_case(out));
        if known && !rest.is_empty() {
            return (Some(out.to_string()), rest);
        }
    }
    (None, selector)
}

/// Pick a single workspace from `matches`, preferring the focused output when
/// the match is only ambiguous across outputs. Returns `Ok(None)` if empty.
fn pick_one<'a>(
    state: &AppData,
    selector: &str,
    matches: Vec<&'a Workspace>,
) -> Result<Option<&'a Workspace>, Error> {
    match matches.len() {
        0 => return Ok(None),
        1 => return Ok(Some(matches[0])),
        _ => {}
    }
    if let Some(focused) = focused_output_name(state) {
        let on_focused: Vec<_> = matches
            .iter()
            .copied()
            .filter(|ws| workspace_output_name(state, ws).as_deref() == Some(focused.as_str()))
            .collect();
        if on_focused.len() == 1 {
            return Ok(Some(on_focused[0]));
        }
    }
    let names: Vec<_> = matches.iter().map(|ws| qualified_name(state, ws)).collect();
    Err(Error::AmbiguousMatch(format!(
        "selector '{selector}' matches multiple workspaces: {} \
         (use OUTPUT:NAME to pick one)",
        names.join(", ")
    )))
}

fn resolve_workspace<'a>(state: &'a AppData, selector: &str) -> Result<&'a Workspace, Error> {
    let (output, sel) = split_output_prefix(state, selector);

    let workspaces: Vec<&Workspace> = state
        .workspace_state
        .workspaces()
        .filter(|ws| match &output {
            Some(o) => workspace_output_name(state, ws).is_some_and(|n| n.eq_ignore_ascii_case(o)),
            None => true,
        })
        .collect();

    let filter = |pred: &dyn Fn(&Workspace) -> bool| -> Vec<&'a Workspace> {
        workspaces.iter().copied().filter(|ws| pred(ws)).collect()
    };
    let lower = sel.to_lowercase();

    // 1. Exact match on name, 2. exact match on id
    if let Some(ws) = pick_one(state, selector, filter(&|ws| ws.name == sel))? {
        return Ok(ws);
    }
    if let Some(ws) = pick_one(state, selector, filter(&|ws| ws.id.as_deref() == Some(sel)))? {
        return Ok(ws);
    }
    // 3. The keyword "active" — after exact matches so a workspace literally
    //    named "active" still wins, but before fuzzy matching.
    if sel.eq_ignore_ascii_case("active") {
        if let Some(ws) = pick_one(state, selector, filter(&is_active))? {
            return Ok(ws);
        }
    }
    // 4. Case-insensitive substring match on name
    if let Some(ws) = pick_one(
        state,
        selector,
        filter(&|ws| ws.name.to_lowercase().contains(&lower)),
    )? {
        return Ok(ws);
    }

    Err(Error::NotFound(format!(
        "no workspace matching '{selector}'"
    )))
}

// ── Workspace mutations ───────────────────────────────────────────────────────

fn commit_workspaces(
    state: &AppData,
    eq: &mut wayland_client::EventQueue<AppData>,
) -> Result<(), crate::Error> {
    if let Ok(mgr) = state.workspace_state.workspace_manager().get() {
        mgr.commit();
    }
    eq.flush().map_err(|e| crate::Error::Other(e.to_string()))
}

pub fn workspace_activate(
    state: &AppData,
    eq: &mut wayland_client::EventQueue<AppData>,
    selector: &str,
) -> Result<(), crate::Error> {
    let ws = resolve_workspace_pub(state, selector)?;
    ws.handle.activate();
    commit_workspaces(state, eq)
}

pub fn workspace_rename(
    state: &AppData,
    eq: &mut wayland_client::EventQueue<AppData>,
    selector: &str,
    new_name: &str,
) -> Result<(), crate::Error> {
    let ws = resolve_workspace_pub(state, selector)?;
    ws.cosmic_handle
        .as_ref()
        .ok_or_else(|| {
            crate::Error::ProtocolNotAvailable("zcosmic-workspace-v2 not available".into())
        })?
        .rename(new_name.to_string());
    commit_workspaces(state, eq)
}

pub fn workspace_set_tiling(
    state: &AppData,
    eq: &mut wayland_client::EventQueue<AppData>,
    selector: &str,
    enabled: bool,
) -> Result<(), crate::Error> {
    use cosmic_protocols::workspace::v2::client::zcosmic_workspace_handle_v2::TilingState;
    let ws = resolve_workspace_pub(state, selector)?;
    let cosmic = ws.cosmic_handle.as_ref().ok_or_else(|| {
        crate::Error::ProtocolNotAvailable("zcosmic-workspace-v2 not available".into())
    })?;
    cosmic.set_tiling_state(if enabled {
        TilingState::TilingEnabled
    } else {
        TilingState::FloatingOnly
    });
    commit_workspaces(state, eq)
}

pub fn workspace_set_tiling_default(
    state: &AppData,
    eq: &mut wayland_client::EventQueue<AppData>,
    enabled: bool,
) -> Result<usize, crate::Error> {
    use cosmic_protocols::workspace::v2::client::zcosmic_workspace_handle_v2::TilingState;
    let occupied: std::collections::HashSet<_> = state
        .toplevel_info_state
        .toplevels()
        .flat_map(|t| t.workspace.iter().cloned())
        .collect();
    let tiling = if enabled {
        TilingState::TilingEnabled
    } else {
        TilingState::FloatingOnly
    };
    let mut changed = 0;
    for ws in state.workspace_state.workspaces() {
        if !occupied.contains(&ws.handle) {
            if let Some(cosmic) = &ws.cosmic_handle {
                cosmic.set_tiling_state(tiling);
                changed += 1;
            }
        }
    }
    commit_workspaces(state, eq)?;
    Ok(changed)
}

pub fn workspace_pin(
    state: &AppData,
    eq: &mut wayland_client::EventQueue<AppData>,
    selector: &str,
) -> Result<(), crate::Error> {
    let ws = resolve_workspace_pub(state, selector)?;
    ws.cosmic_handle
        .as_ref()
        .ok_or_else(|| {
            crate::Error::ProtocolNotAvailable("zcosmic-workspace-v2 not available".into())
        })?
        .pin();
    commit_workspaces(state, eq)
}

pub fn workspace_unpin(
    state: &AppData,
    eq: &mut wayland_client::EventQueue<AppData>,
    selector: &str,
) -> Result<(), crate::Error> {
    let ws = resolve_workspace_pub(state, selector)?;
    ws.cosmic_handle
        .as_ref()
        .ok_or_else(|| {
            crate::Error::ProtocolNotAvailable("zcosmic-workspace-v2 not available".into())
        })?
        .unpin();
    commit_workspaces(state, eq)
}

pub fn workspace_move_before(
    state: &AppData,
    eq: &mut wayland_client::EventQueue<AppData>,
    workspace: &str,
    before: &str,
) -> Result<(), crate::Error> {
    let ws = resolve_workspace_pub(state, workspace)?;
    let other = resolve_workspace_pub(state, before)?;
    ws.cosmic_handle
        .as_ref()
        .ok_or_else(|| {
            crate::Error::ProtocolNotAvailable("zcosmic-workspace-v2 not available".into())
        })?
        .move_before(&other.handle, 0);
    commit_workspaces(state, eq)
}

pub fn workspace_move_after(
    state: &AppData,
    eq: &mut wayland_client::EventQueue<AppData>,
    workspace: &str,
    after: &str,
) -> Result<(), crate::Error> {
    let ws = resolve_workspace_pub(state, workspace)?;
    let other = resolve_workspace_pub(state, after)?;
    ws.cosmic_handle
        .as_ref()
        .ok_or_else(|| {
            crate::Error::ProtocolNotAvailable("zcosmic-workspace-v2 not available".into())
        })?
        .move_after(&other.handle, 0);
    commit_workspaces(state, eq)
}
