//! Private-beta outbound presence relay with separately opted-in questions about projects.
//! Ticket scope comes only from fixed-host HTTPS and is independently bound by
//! a compiled Ed25519 server pin before any device signature is transmitted.
use crate::mesh_rc67_presence_qa::{sign_presence_jws, PresenceContext};
use crate::mesh_rc72_signed_server_qa::{
    verify_rc70_challenge_packet, verify_signed_server_notice, ExpectedServerNotice,
    PinnedServerContext,
};
use crate::remote_mcp_owner_review::{for_client, TARGET_CLIENT_HEADER};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ed25519_dalek::{SigningKey, VerifyingKey};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::task::JoinHandle;
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

mod git_status;
mod process_tree;
mod project_commands;
mod project_contract;
mod project_files;
mod project_git;
mod project_mask;
mod project_runs;
mod project_session;
mod project_tools;
mod remembered;
mod terminal_profile;

const HOST: &str = "https://remote-mcp.katoos.de";
const SOCKET: &str = "wss://remote-mcp.katoos.de/api/device-relay/socket";
const FRESH_MS: u64 = 15_000;
const PROJECT_SESSION_MS: u64 = 15 * 60_000;
/// How long the connector lets a ticket wait to be used.
const TICKET_MS: u64 = 30_000;
const MAX_READINGS: usize = 30;
const AUTH_TIMEOUT: Duration = Duration::from_secs(12);
/// How often a remembered connection is looked after that does not run yet.
const RESTORE_EVERY: Duration = Duration::from_secs(20);
/// A refused one waits longer. The approval may be renewed on another device.
const REFUSED_FOR: Duration = Duration::from_secs(10 * 60);
/// Ends that wait early, once something on this device may have changed the answer.
static ANSWER_MAY_DIFFER: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// What chats have started on this device.
static RUNS: project_runs::Runs = project_runs::Runs::new();

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RelayStatus {
    state: String,
    last_heartbeat_at: Option<u64>,
    expires_at: Option<u64>,
    error_code: Option<String>,
    device_access_enabled: bool,
    remote_jobs_enabled: bool,
    read_only_git_status_enabled: bool,
    project_tools_enabled: bool,
    approved_project_ids: Vec<String>,
    terminal_profiles_enabled: bool,
    /// What chats have asked over this connection, latest first.
    readings: Vec<project_session::Reading>,
    /// The projects of the last start, also after the connection ended.
    selected_project_ids: Vec<String>,
    /// Whether KatoSync connects again on its own.
    remembered: bool,
    /// Commands of this client that run right now, also without a connection.
    running_commands: Vec<project_runs::Running>,
}
impl RelayStatus {
    fn state(state: &str, error: Option<&str>) -> Self {
        Self {
            state: state.into(),
            last_heartbeat_at: None,
            expires_at: None,
            error_code: error.map(str::to_owned),
            device_access_enabled: false,
            remote_jobs_enabled: false,
            read_only_git_status_enabled: false,
            project_tools_enabled: false,
            approved_project_ids: Vec::new(),
            terminal_profiles_enabled: false,
            readings: Vec::new(),
            selected_project_ids: Vec::new(),
            remembered: false,
            running_commands: Vec::new(),
        }
    }
}
struct Runtime {
    generation: u64,
    status: RelayStatus,
    deadline: Option<Instant>,
    task: Option<JoinHandle<()>>,
    terminal_scopes: Vec<crate::remote_mcp_terminal::Scope>,
    readings: VecDeque<project_session::Reading>,
    selected: Vec<String>,
    refused_at: Option<Instant>,
}
impl Runtime {
    fn idle(generation: u64) -> Self {
        Self {
            generation,
            status: RelayStatus::state("idle", None),
            deadline: None,
            task: None,
            terminal_scopes: Vec::new(),
            readings: VecDeque::new(),
            selected: Vec::new(),
            refused_at: None,
        }
    }
    fn observed(&self) -> RelayStatus {
        RelayStatus {
            readings: self.readings.iter().cloned().collect(),
            selected_project_ids: self.selected.clone(),
            ..self.proven()
        }
    }
    /// A connection without a fresh proof is never reported as connected.
    fn proven(&self) -> RelayStatus {
        if self.status.state == "connected" {
            let fresh = now_ms().is_ok_and(|now| {
                self.status
                    .last_heartbeat_at
                    .is_some_and(|last| now >= last && now - last < FRESH_MS)
                    && self.status.expires_at.is_some_and(|expires| now < expires)
            }) && self
                .deadline
                .is_some_and(|deadline| Instant::now() < deadline)
                && self.task.as_ref().is_some_and(|t| !t.is_finished());
            if !fresh {
                return RelayStatus::state(
                    "reconnecting",
                    Some("REMOTE_MCP_RELAY_HEARTBEAT_EXPIRED"),
                );
            }
        }
        self.status.clone()
    }
}
/// One connection per client. Ending one never touches another.
#[derive(Default)]
struct Relays {
    /// Counts every start and stop of any client, so no two connections share a number.
    generation: u64,
    clients: HashMap<Uuid, Runtime>,
}
static RELAYS: OnceLock<Mutex<Relays>> = OnceLock::new();
fn relays() -> MutexGuard<'static, Relays> {
    RELAYS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}
/// Tests never touch what the installed app remembered.
fn remembered_store() -> Result<remembered::Store, String> {
    #[cfg(test)]
    let folder = Ok::<_, ()>(
        std::env::temp_dir().join(format!("katosync-remembered-{}", std::process::id())),
    );
    #[cfg(not(test))]
    let folder = crate::app_support_dir().map(|folder| folder.join("remote-mcp"));
    folder
        .map(remembered::Store)
        .map_err(|_| "REMOTE_MCP_RELAY_STORE_UNAVAILABLE".into())
}
fn ids(projects: &[git_status::ApprovedProject]) -> Vec<String> {
    projects.iter().map(|project| project.id.clone()).collect()
}
/// Exactly one started connection of one client in one sign-in.
#[derive(Clone, Copy)]
struct Link {
    client: Uuid,
    generation: u64,
    owner_generation: u64,
}
impl Link {
    fn current(self) -> Result<(), String> {
        self.current_in(&relays())
    }
    fn current_in(self, relays: &Relays) -> Result<(), String> {
        if relays
            .clients
            .get(&self.client)
            .is_none_or(|r| r.generation != self.generation)
            || crate::native_owner_session_generation() != self.owner_generation
        {
            return Err("REMOTE_MCP_OWNER_CHANGED".into());
        }
        Ok(())
    }
}
fn now_ms() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .map_err(|_| "REMOTE_MCP_RELAY_CLOCK_INVALID".into())
}
/// This device's clock, corrected to the connector's. Both sides check the time in every
/// signed message, and a device that is a minute off is common.
#[derive(Clone, Copy)]
struct Clock {
    offset: i64,
}
impl Clock {
    /// The connector issued the ticket between two local times. Only a time outside of
    /// them shows that this clock is wrong.
    fn from_ticket(ticket: &Ticket, asked: u64, answered: u64) -> Self {
        let issued = ticket.ticket_expires_at_ms.saturating_sub(TICKET_MS);
        // The end of an approval can shorten the ticket and hide when it was issued.
        let known = ticket.ticket_expires_at_ms < ticket.expires_at_ms;
        let offset = if known && !(asked..=answered).contains(&issued) {
            (issued as i64).wrapping_sub(answered as i64)
        } else {
            0
        };
        Self { offset }
    }
    fn now(self) -> Result<u64, String> {
        now_ms()?
            .checked_add_signed(self.offset)
            .ok_or_else(|| "REMOTE_MCP_RELAY_CLOCK_INVALID".into())
    }
    fn local(self, time: u64) -> u64 {
        time.saturating_add_signed(self.offset.saturating_neg())
    }
}
fn publish(link: Link, state: &str, error: Option<&str>) {
    let mut relays = relays();
    if let Some(r) = relays
        .clients
        .get_mut(&link.client)
        .filter(|r| r.generation == link.generation)
    {
        r.status = RelayStatus::state(state, error);
        r.deadline = None;
        r.terminal_scopes.clear();
        r.refused_at = (state == "blocked").then(Instant::now);
    }
}
fn publish_ack(
    link: Link,
    acknowledged_at: u64,
    expires: u64,
    ticket: &Ticket,
    projects: &[git_status::ApprovedProject],
) -> Result<(), String> {
    let mut relays = relays();
    let r = relays
        .clients
        .get_mut(&link.client)
        .filter(|r| {
            r.generation == link.generation
                && crate::native_owner_session_generation() == link.owner_generation
        })
        .ok_or("REMOTE_MCP_OWNER_CHANGED")?;
    let now = now_ms()?;
    if expires <= now || now < acknowledged_at || now.saturating_sub(acknowledged_at) >= FRESH_MS {
        return Err("REMOTE_MCP_RELAY_HEARTBEAT_EXPIRED".into());
    }
    let project_ids = &ticket.admitted_project_ids;
    let terminal = ticket
        .native_tool_names
        .iter()
        .any(|name| name == crate::remote_mcp_terminal::TOOL);
    r.terminal_scopes = if terminal {
        projects
            .iter()
            .map(|project| crate::remote_mcp_terminal::Scope {
                relay_generation: link.generation,
                owner_generation: link.owner_generation,
                owner_id: ticket.owner_id,
                tenant_id: ticket.tenant_id,
                oauth_client_id: link.client,
                grant_id: ticket.grant_id,
                device_id: ticket.device_id,
                project_id: project.id.clone(),
                authority_revision: ticket
                    .authority_revision
                    .clone()
                    .expect("validated terminal ticket"),
                root: project.root.clone(),
            })
            .collect()
    } else {
        Vec::new()
    };
    r.status = RelayStatus {
        last_heartbeat_at: Some(acknowledged_at),
        expires_at: Some(expires),
        read_only_git_status_enabled: !project_ids.is_empty(),
        project_tools_enabled: ticket.project_tools,
        approved_project_ids: project_ids.to_vec(),
        terminal_profiles_enabled: terminal,
        ..RelayStatus::state("connected", None)
    };
    r.deadline = Some(Instant::now() + Duration::from_millis(expires - now));
    Ok(())
}
/// Without a client this reports the most active connection of all, so a running one
/// stays visible, and can be ended, while the clients cannot be read.
pub(crate) fn remote_mcp_relay_status(client: Option<Uuid>) -> RelayStatus {
    const ACTIVITY: [&str; 4] = ["blocked", "reconnecting", "connecting", "connected"];
    let mut status = relays()
        .clients
        .iter()
        .filter(|(id, _)| client.is_none_or(|client| client == **id))
        .map(|(_, r)| r.observed())
        .max_by_key(|status| ACTIVITY.iter().position(|state| *state == status.state))
        .unwrap_or_else(|| RelayStatus::state("idle", None));
    if let Ok(store) = remembered_store() {
        let kept = client.and_then(|client| store.read(client));
        let any = || !store.clients::<git_status::ApprovedProject>().is_empty();
        status.remembered = kept.is_some() || client.is_none() && any();
        if let (Some(kept), true) = (kept, status.selected_project_ids.is_empty()) {
            status.selected_project_ids = ids(kept.entries());
        }
    }
    status.running_commands = RUNS.running(client);
    status
}
pub(crate) fn invalidate_owner_session() {
    let ended = std::mem::take(&mut relays().clients);
    for task in ended.into_values().filter_map(|r| r.task) {
        task.abort();
    }
    crate::remote_mcp_terminal::invalidate();
}
/// After the owner signed out nothing connects again on its own, and nothing they allowed
/// goes on.
pub(crate) fn forget_remembered() {
    fn forget<T: remembered::Entry>(store: &remembered::Store) {
        let clients = store.clients::<T>().into_iter();
        clients.for_each(|client| store.forget::<T>(client));
    }
    {
        let _relays = relays();
        if let Ok(store) = remembered_store() {
            forget::<git_status::ApprovedProject>(&store);
            forget::<project_commands::ApprovedCommand>(&store);
        }
    }
    RUNS.clear();
}
/// A client that connects again later starts without any command.
pub(crate) async fn client_revoked(client: Uuid) {
    {
        let _relays = relays();
        if let Ok(store) = remembered_store() {
            store.forget::<project_commands::ApprovedCommand>(client);
        }
    }
    remote_mcp_relay_stop(Some(client)).await;
}
/// Before the app ends. Without a connection no chat starts anything new.
pub(crate) async fn end_commands() {
    invalidate_owner_session();
    RUNS.stop_all().await;
}
/// Makes room for a new connection of this client, or for none. A decision of the owner
/// also ends what was remembered. Only a restored connection goes on from there, and only
/// if the owner has not decided otherwise in the meantime.
async fn reserve(
    client: Uuid,
    restored: Option<&remembered::Remembered<git_status::ApprovedProject>>,
) -> Option<u64> {
    let (generation, old) = {
        let mut relays = relays();
        let store = remembered_store().ok();
        if let Some(kept) = restored {
            if !store.is_some_and(|store| store.still_holds(client, kept)) {
                return None;
            }
        } else if let Some(store) = store {
            store.forget::<git_status::ApprovedProject>(client);
        }
        relays.generation = relays.generation.wrapping_add(1);
        let generation = relays.generation;
        let mut next = Runtime::idle(generation);
        let mut old = relays.clients.remove(&client);
        if let Some(old) = &mut old {
            next.readings = std::mem::take(&mut old.readings);
            next.selected = std::mem::take(&mut old.selected);
        }
        relays.clients.insert(client, next);
        (generation, old)
    };
    if let Some(old) = old {
        crate::remote_mcp_terminal::end_relay(old.generation);
        if let Some(task) = old.task {
            task.abort();
            let _ = task.await;
        }
    }
    Some(generation)
}
/// Without a client this ends every connection.
pub(crate) async fn remote_mcp_relay_stop(client: Option<Uuid>) -> RelayStatus {
    let ending: Vec<Uuid> = match client {
        Some(client) => vec![client],
        None => {
            let kept = remembered_store();
            let kept = kept.map(|store| store.clients::<git_status::ApprovedProject>());
            let running = relays().clients.keys().copied().collect::<Vec<_>>();
            running
                .into_iter()
                .chain(kept.unwrap_or_default())
                .collect()
        }
    };
    for client in ending {
        reserve(client, None).await;
    }
    RUNS.stop_where(|of, _| client.is_none_or(|client| client == of));
    remote_mcp_relay_status(client)
}
fn registry() -> Result<serde_json::Value, String> {
    crate::project_registry::project_registry_load()
        .ok()
        .flatten()
        .ok_or_else(|| "REMOTE_MCP_GIT_REGISTRY_INVALID".into())
}
pub(crate) async fn remote_mcp_relay_projects() -> Result<serde_json::Value, String> {
    let owner = crate::remote_mcp_owner_review::context(None).await?;
    let registry = registry()?;
    let options = git_status::project_options(&registry).map_err(str::to_owned)?;
    crate::remote_mcp_owner_review::check_generation(&owner)?;
    serde_json::to_value(options).map_err(|_| "REMOTE_MCP_GIT_REGISTRY_INVALID".into())
}
/// Liefert ausschließlich den frischen, lokal ausgewählten CLI-Projektkontext.
pub(crate) fn terminal_review_scope(
    client: Uuid,
    project_id: &str,
) -> Result<crate::remote_mcp_terminal::Scope, String> {
    let observed = remote_mcp_relay_status(Some(client));
    if observed.state != "connected" || !observed.terminal_profiles_enabled {
        return Err("REMOTE_MCP_TERMINAL_CONNECTION_REQUIRED".into());
    }
    let scope = {
        let relays = relays();
        let r = relays
            .clients
            .get(&client)
            .ok_or("REMOTE_MCP_TERMINAL_CONNECTION_REQUIRED")?;
        let scope = r
            .terminal_scopes
            .iter()
            .find(|s| s.project_id == project_id)
            .cloned()
            .ok_or("REMOTE_MCP_TERMINAL_PROJECT_REQUIRED")?;
        if scope.relay_generation != r.generation
            || scope.owner_generation != crate::native_owner_session_generation()
            || !r.deadline.is_some_and(|d| Instant::now() < d)
        {
            return Err("REMOTE_MCP_TERMINAL_CONNECTION_REQUIRED".into());
        }
        scope
    };
    let project = git_status::approve_projects(&registry()?, &[project_id.to_string()])
        .map_err(str::to_owned)?;
    if project[0].root != scope.root {
        return Err("REMOTE_MCP_GIT_PROJECT_CHANGED".into());
    }
    Ok(scope)
}
pub(crate) async fn remote_mcp_relay_start(
    client: Uuid,
    project_ids: Vec<String>,
    allow_terminal_profiles: bool,
    remember: bool,
) -> Result<RelayStatus, String> {
    if allow_terminal_profiles && project_ids.is_empty() {
        return Err("REMOTE_MCP_TERMINAL_PROJECT_REQUIRED".into());
    }
    server_key()?;
    // Bind selection before any asynchronous work. The reserved supervisor
    // verifies this same owner's live session before requesting a ticket.
    let owner_generation = crate::native_owner_session_generation();
    let projects = if project_ids.is_empty() {
        Vec::new()
    } else {
        git_status::approve_projects(&registry()?, &project_ids).map_err(str::to_owned)?
    };
    let link = Link {
        client,
        generation: reserve(client, None)
            .await
            .ok_or("REMOTE_MCP_OWNER_CHANGED")?,
        owner_generation,
    };
    RUNS.stop_where(|of, command| of == client && !projects.contains(&command.project));
    connect(link, projects, allow_terminal_profiles, remember)
}
fn connect(
    link: Link,
    projects: Vec<git_status::ApprovedProject>,
    allow_terminal_profiles: bool,
    remember: bool,
) -> Result<RelayStatus, String> {
    let selected = ids(&projects);
    let work = supervise(link, projects, allow_terminal_profiles, remember);
    begin(link, selected, work)
}
fn begin(
    link: Link,
    selected: Vec<String>,
    work: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<RelayStatus, String> {
    let mut relays = relays();
    link.current_in(&relays)?;
    let r = relays
        .clients
        .get_mut(&link.client)
        .ok_or("REMOTE_MCP_OWNER_CHANGED")?;
    r.status = RelayStatus::state("connecting", None);
    r.selected = selected;
    r.task = Some(tokio::spawn(work));
    Ok(r.status.clone())
}

/// The commands a client may start in one project, and what the project suggests.
#[derive(Serialize)]
pub(crate) struct ProjectCommands {
    approved: Vec<ApprovedLine>,
    suggestions: Vec<project_commands::Suggestion>,
}
#[derive(Serialize)]
struct ApprovedLine {
    id: String,
    line: String,
    folder: String,
}
pub(crate) enum CommandChange {
    None,
    Approve { line: String, folder: String },
    Remove { id: String },
}
/// Only the owner changes these commands, here in the app. A chat has no tool for it.
pub(crate) async fn remote_mcp_relay_commands(
    client: Uuid,
    project_id: String,
    change: CommandChange,
) -> Result<ProjectCommands, String> {
    let generation = crate::native_owner_session_generation();
    let (owner, key) = owner_and_key().await?;
    let projects = git_status::approve_projects(&registry()?, &[project_id]);
    let project = projects.map_err(str::to_owned)?.remove(0);
    let commands = change_commands(owner, client, &key, generation, &project, change)?;
    let suggested = tokio::task::spawn_blocking(move || project_commands::suggestions(&project));
    let mut suggestions = suggested
        .await
        .map_err(|_| "REMOTE_MCP_COMMAND_UNAVAILABLE")?;
    suggestions.retain(|new| {
        !commands
            .iter()
            .any(|c| c.line == new.line && c.folder == new.folder)
    });
    let approved = commands.into_iter().map(|command| ApprovedLine {
        id: command.id,
        line: command.line,
        folder: command.folder,
    });
    Ok(ProjectCommands {
        approved: approved.collect(),
        suggestions,
    })
}
fn change_commands(
    owner: Uuid,
    client: Uuid,
    key: &SigningKey,
    generation: u64,
    project: &git_status::ApprovedProject,
    change: CommandChange,
) -> Result<Vec<project_commands::ApprovedCommand>, String> {
    // Two windows cannot overwrite each other, and a sign-out in between stays one.
    let relays = relays();
    if crate::native_owner_session_generation() != generation {
        return Err("REMOTE_MCP_OWNER_CHANGED".into());
    }
    let mut commands = approved_commands(owner, client, key);
    match change {
        CommandChange::None => {}
        CommandChange::Approve { line, folder } => {
            let command = project_commands::approve(project, &line, &folder, &commands)?;
            commands.push(command);
            keep_commands(owner, client, key, &commands)?;
        }
        CommandChange::Remove { id } => {
            let removed =
                |c: &project_commands::ApprovedCommand| c.project == *project && c.id == id;
            commands.retain(|command| !removed(command));
            keep_commands(owner, client, key, &commands)?;
            // A start holds the list of runs and then asks for the connection.
            drop(relays);
            RUNS.stop_where(|of, command| of == client && removed(command));
        }
    }
    commands.retain(|command| command.project == *project);
    Ok(commands)
}
fn approved_commands(
    owner: Uuid,
    client: Uuid,
    key: &SigningKey,
) -> Vec<project_commands::ApprovedCommand> {
    let kept = remembered_store().ok().and_then(|store| store.read(client));
    let kept = kept.filter(|kept| kept.proven(owner, client, &key.verifying_key()));
    kept.map_or(Vec::new(), |kept| kept.entries().to_vec())
}
/// Nothing is allowed any more as soon as the connection was ended.
fn approved_while(
    link: Link,
    owner: Uuid,
    key: &SigningKey,
) -> Vec<project_commands::ApprovedCommand> {
    match link.current() {
        Ok(()) => approved_commands(owner, link.client, key),
        Err(_) => Vec::new(),
    }
}
fn keep_commands(
    owner: Uuid,
    client: Uuid,
    key: &SigningKey,
    commands: &[project_commands::ApprovedCommand],
) -> Result<(), String> {
    let kept = remembered_store()?.keep(owner, client, commands, key);
    kept.map_err(|_| "REMOTE_MCP_RELAY_STORE_UNAVAILABLE".into())
}
pub(crate) fn remote_mcp_relay_stop_command(run: Uuid) {
    RUNS.stop(run);
}

/// Brings remembered connections back for as long as the app runs.
pub(crate) async fn restore_connections() {
    let start = |link, projects| drop(connect(link, projects, false, false));
    loop {
        let registry = crate::project_registry::project_registry_load();
        let registry = registry.ok().flatten().unwrap_or_default();
        let wait = match restore(&registry, owner_and_key, start).await {
            Err(code) if !transient(&code) => REFUSED_FOR,
            _ => RESTORE_EVERY,
        };
        let _ = tokio::time::timeout(wait, ANSWER_MAY_DIFFER.notified()).await;
    }
}
/// After a sign-in or an approval on this device a refused connection may work again.
pub(crate) fn try_refused_again() {
    for r in relays().clients.values_mut() {
        r.refused_at = None;
    }
    ANSWER_MAY_DIFFER.notify_one();
}
async fn restore(
    registry: &serde_json::Value,
    owner_and_key: impl AsyncFnOnce() -> Result<(Uuid, SigningKey), String>,
    start: impl Fn(Link, Vec<git_status::ApprovedProject>),
) -> Result<(), String> {
    let owner_generation = crate::native_owner_session_generation();
    let store = remembered_store()?;
    let mut waiting = Vec::new();
    for client in store.clients::<git_status::ApprovedProject>() {
        if let Some(kept) = store.read(client) {
            if let Some(projects) = due(registry, client, kept.entries()) {
                waiting.push((client, kept, projects));
            }
        }
    }
    if waiting.is_empty() {
        return Ok(());
    }
    let (owner, key) = owner_and_key().await?;
    for (client, kept, projects) in waiting {
        if !kept.proven(owner, client, &key.verifying_key()) {
            store.forget::<git_status::ApprovedProject>(client);
        } else if let Some(generation) = reserve(client, Some(&kept)).await {
            let link = Link {
                client,
                generation,
                owner_generation,
            };
            start(link, projects);
        }
    }
    Ok(())
}
/// The remembered projects that are there now, if a connection should start with them.
/// One on a drive that is not connected yet follows as soon as it is.
fn due(
    registry: &serde_json::Value,
    client: Uuid,
    kept: &[git_status::ApprovedProject],
) -> Option<Vec<git_status::ApprovedProject>> {
    let there: Vec<_> = kept
        .iter()
        .filter(|project| git_status::verify_registered_root(registry, project).is_ok())
        .cloned()
        .collect();
    if there.is_empty() && !kept.is_empty() {
        return None;
    }
    let relays = relays();
    let due = relays.clients.get(&client).is_none_or(|r| {
        if r.status.state == "blocked" {
            r.refused_at
                .is_none_or(|refused| refused.elapsed() >= REFUSED_FOR)
        } else {
            there.len() > r.selected.len()
        }
    });
    due.then_some(there)
}
/// Only the connection the owner started last is remembered, never one they ended.
fn remember(link: Link, owner: Uuid, key: &SigningKey, projects: &[git_status::ApprovedProject]) {
    let relays = relays();
    if let (Ok(()), Ok(store)) = (link.current_in(&relays), remembered_store()) {
        // If this fails, the status says that nothing is remembered.
        let _ = store.keep(owner, link.client, projects, key);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerPin {
    kid: String,
    x: String,
}
fn server_key() -> Result<(String, VerifyingKey), String> {
    let pin: ServerPin = serde_json::from_str(include_str!("remote_mcp_server_pin.json"))
        .map_err(|_| "REMOTE_MCP_RELAY_PIN_INVALID".to_string())?;
    let bytes: [u8; 32] = URL_SAFE_NO_PAD
        .decode(&pin.x)
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or("REMOTE_MCP_RELAY_PIN_INVALID")?;
    if pin.kid != "katosync_beta4_relay_20261118c" || URL_SAFE_NO_PAD.encode(bytes) != pin.x {
        return Err("REMOTE_MCP_RELAY_PIN_INVALID".into());
    }
    let key =
        VerifyingKey::from_bytes(&bytes).map_err(|_| "REMOTE_MCP_RELAY_PIN_INVALID".to_string())?;
    Ok((pin.kid, key))
}
fn transient(code: &str) -> bool {
    matches!(
        code,
        "REMOTE_MCP_RELAY_UNAVAILABLE"
            | "REMOTE_MCP_RELAY_DISCONNECTED"
            | "REMOTE_MCP_RELAY_HEARTBEAT_EXPIRED"
            | "REMOTE_MCP_RELAY_TIMEOUT"
            | "REMOTE_MCP_RELAY_CLOCK_CHANGED"
            | "REMOTE_MCP_GIT_DEADLINE"
    )
}
async fn supervise(
    link: Link,
    projects: Vec<git_status::ApprovedProject>,
    allow_terminal_profiles: bool,
    mut to_remember: bool,
) {
    let mut backoff = 1;
    loop {
        if link.current().is_err() {
            return;
        }
        publish(link, "connecting", None);
        match session(link, &projects, allow_terminal_profiles, &mut to_remember).await {
            Ok(()) => {
                backoff = 1;
                publish(link, "reconnecting", None);
            }
            Err(code) if transient(&code) => {
                publish(link, "reconnecting", Some(&code));
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                backoff = (backoff * 2).min(16);
            }
            Err(code) => {
                // The approval may have ended on another device, and with it what it allowed.
                if link.current().is_ok() {
                    RUNS.stop_where(|of, _| of == link.client);
                }
                publish(link, "blocked", Some(&code));
                return;
            }
        }
    }
}
async fn bounded_body(mut response: reqwest::Response) -> Result<Zeroizing<Vec<u8>>, String> {
    if response.content_length().is_some_and(|n| n > 32_768) {
        return Err("REMOTE_MCP_RELAY_RESPONSE_INVALID".into());
    }
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "REMOTE_MCP_RELAY_UNAVAILABLE".to_string())?
    {
        if body.len().saturating_add(chunk.len()) > 32_768 {
            return Err("REMOTE_MCP_RELAY_RESPONSE_INVALID".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
fn http_error(status: reqwest::StatusCode) -> String {
    if status.is_server_error() || status.as_u16() == 429 {
        "REMOTE_MCP_RELAY_UNAVAILABLE".into()
    } else if status.as_u16() == 401 {
        "REMOTE_MCP_RELAY_LOGIN_REQUIRED".into()
    } else {
        "REMOTE_MCP_RELAY_CONSENT_REQUIRED".into()
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enrollment {
    device_id: Uuid,
    owner_user_id: Uuid,
    signing_public_key: String,
    fingerprint: String,
    membership_state: String,
    enrolled_at: Option<String>,
    revoked_at: Option<String>,
}
async fn own_device(
    client: &reqwest::Client,
    token: &str,
    owner: Uuid,
    key: &SigningKey,
) -> Result<Uuid, String> {
    let public = URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes());
    let response=client.get(format!("{}/rest/v1/mesh_devices",crate::KATOSYNC_AUTH_URL))
        .header("Accept-Profile","katosync").header("apikey",crate::KATOSYNC_AUTH_ANON_KEY)
        .bearer_auth(token).query(&[
            ("select","device_id,owner_user_id,signing_public_key,fingerprint,membership_state,enrolled_at,revoked_at"),
            ("owner_user_id",&format!("eq.{owner}")),("signing_public_key",&format!("eq.{public}")),("limit","2")])
        .send().await.map_err(|_|"REMOTE_MCP_RELAY_UNAVAILABLE".to_string())?;
    if !response.status().is_success() {
        return Err(http_error(response.status()));
    }
    let records: Vec<Enrollment> = serde_json::from_slice(&bounded_body(response).await?)
        .map_err(|_| "REMOTE_MCP_RELAY_RESPONSE_INVALID".to_string())?;
    if records.len() != 1 {
        return Err("REMOTE_MCP_RELAY_DEVICE_NOT_ENROLLED".into());
    }
    let row = &records[0];
    if row.owner_user_id != owner
        || row.signing_public_key != public
        || row.fingerprint != crate::mesh_identity::fingerprint(&key.verifying_key())
        || row.enrolled_at.is_none()
        || row.revoked_at.is_some()
        || row.membership_state != "trusted"
    {
        return Err("REMOTE_MCP_RELAY_DEVICE_CONSENT_REQUIRED".into());
    }
    Ok(row.device_id)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Ticket {
    version: u8,
    protocol: String,
    owner_id: Uuid,
    tenant_id: Uuid,
    grant_id: Uuid,
    device_id: Uuid,
    session_id: Uuid,
    ticket: String,
    challenge_id: Uuid,
    device_key_id: String,
    revoke_epoch: u64,
    ticket_expires_at_ms: u64,
    expires_at_ms: u64,
    readmit_at_ms: u64,
    route: String,
    remote_execution_allowed: bool,
    #[serde(default)]
    native_tool_names: Vec<String>,
    #[serde(default)]
    admitted_project_ids: Vec<String>,
    #[serde(default)]
    oauth_client_id: Option<Uuid>,
    #[serde(default)]
    authority_revision: Option<String>,
    /// A longer connection for the questions in `project_session`.
    #[serde(default)]
    project_tools: bool,
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.ticket.zeroize();
    }
}
#[cfg(test)]
fn valid_ticket(
    t: &Ticket,
    owner: Uuid,
    device: Uuid,
    key: &SigningKey,
    now: u64,
    projects: &[git_status::ApprovedProject],
) -> Result<(), String> {
    let client = t.oauth_client_id.unwrap_or_default();
    valid_ticket_with_profiles(t, client, owner, device, key, now, projects, false)
}
fn valid_ticket_with_profiles(
    t: &Ticket,
    client: Uuid,
    owner: Uuid,
    device: Uuid,
    key: &SigningKey,
    now: u64,
    projects: &[git_status::ApprovedProject],
    allow_terminal_profiles: bool,
) -> Result<(), String> {
    if allow_terminal_profiles && projects.is_empty() {
        return Err("REMOTE_MCP_RELAY_TICKET_SCOPE_INVALID".into());
    }
    let expected_names = if allow_terminal_profiles {
        vec![git_status::TOOL, crate::remote_mcp_terminal::TOOL]
    } else {
        vec![git_status::TOOL]
    };
    let longest = if t.project_tools {
        PROJECT_SESSION_MS
    } else {
        45_000
    };
    let digest = Sha256::digest(key.verifying_key().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let ids = [
        t.owner_id,
        t.tenant_id,
        t.grant_id,
        t.device_id,
        t.session_id,
        t.challenge_id,
    ];
    if t.version != 1
        || t.protocol != "rc67-beta-native-v1"
        || t.owner_id != owner
        || t.device_id != device
        || t.oauth_client_id != Some(client)
        || ids.iter().any(|id| {
            !(1..=8).contains(&id.get_version_num())
                || !matches!(id.get_variant(), uuid::Variant::RFC4122)
        })
        || t.device_key_id != format!("mesh_ed25519_{}", &digest[..40])
        || t.route != "/api/device-relay/socket"
        || t.remote_execution_allowed
        || t.ticket.len() != 64
        || !t
            .ticket
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || t.revoke_epoch > 2_147_483_647
        || t.ticket_expires_at_ms <= now
        || t.ticket_expires_at_ms > t.expires_at_ms
        || t.expires_at_ms <= now
        || t.expires_at_ms.saturating_sub(now) > longest
        || t.readmit_at_ms == 0
        || t.readmit_at_ms > t.expires_at_ms
    {
        return Err("REMOTE_MCP_RELAY_TICKET_INVALID".into());
    }
    let tools_admitted = if projects.is_empty() {
        t.native_tool_names.is_empty() && !t.project_tools
    } else if t.project_tools {
        !project_session::known_tools(t).is_empty()
    } else {
        t.native_tool_names == expected_names
    };
    let revision = t.authority_revision.as_deref();
    if t.admitted_project_ids.len() != projects.len()
        || t.admitted_project_ids.iter().collect::<HashSet<_>>().len() != projects.len()
        || projects
            .iter()
            .any(|project| !t.admitted_project_ids.contains(&project.id))
        || !tools_admitted
        || (!projects.is_empty() && !revision.is_some_and(git_status::valid_revision))
    {
        return Err("REMOTE_MCP_RELAY_TICKET_SCOPE_INVALID".into());
    }
    Ok(())
}
fn renewal_deadline(ticket: &Ticket) -> u64 {
    ticket
        .readmit_at_ms
        .min(ticket.expires_at_ms.saturating_sub(FRESH_MS))
}

fn renewal_due(now: u64, start_wall: u64, elapsed: u64, renew_at: u64) -> Result<bool, String> {
    if now < start_wall || now.saturating_sub(start_wall).abs_diff(elapsed) > 5_000 {
        return Err("REMOTE_MCP_RELAY_CLOCK_CHANGED".into());
    }
    Ok(now >= renew_at || elapsed >= renew_at.saturating_sub(start_wall))
}

fn remaining_execution_ms(deadline: u64, now: u64) -> Result<u64, String> {
    deadline
        .checked_sub(now)
        .filter(|remaining| *remaining > 0)
        .ok_or_else(|| "REMOTE_MCP_GIT_DEADLINE".into())
}

/// The bearer comes only from the native owner store and is attached to the
/// fixed WSS origin. The Worker authenticates it before choosing a device DO;
/// the inner opaque ticket and device-signature checks remain mandatory.
fn websocket_request(
    ticket: &Ticket,
    client: Uuid,
    owner: Uuid,
    device: Uuid,
    token: &str,
) -> Result<tokio_tungstenite::tungstenite::http::Request<()>, String> {
    if ticket.owner_id != owner
        || ticket.device_id != device
        || ticket.oauth_client_id != Some(client)
        || ticket.route != "/api/device-relay/socket"
    {
        return Err("REMOTE_MCP_RELAY_TICKET_SCOPE_INVALID".into());
    }
    crate::remote_mcp_mfa::validate_native_session(token, &owner.to_string())?;
    let mut request = SOCKET
        .into_client_request()
        .map_err(|_| "REMOTE_MCP_RELAY_ENDPOINT_INVALID".to_string())?;
    let bearer = Zeroizing::new(format!("Bearer {token}"));
    let mut authorization = HeaderValue::from_str(bearer.as_str())
        .map_err(|_| "REMOTE_MCP_RELAY_LOGIN_REQUIRED".to_string())?;
    authorization.set_sensitive(true);
    request.headers_mut().insert(
        tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
        authorization,
    );
    let mut opaque_ticket = HeaderValue::from_str(&ticket.ticket)
        .map_err(|_| "REMOTE_MCP_RELAY_TICKET_INVALID".to_string())?;
    opaque_ticket.set_sensitive(true);
    request
        .headers_mut()
        .insert("X-KatoSync-Relay-Ticket", opaque_ticket);
    for (name, id) in [
        ("X-KatoSync-Relay-Device", device),
        (TARGET_CLIENT_HEADER, client),
    ] {
        request.headers_mut().insert(
            name,
            HeaderValue::from_str(&id.to_string())
                .map_err(|_| "REMOTE_MCP_RELAY_TICKET_INVALID".to_string())?,
        );
    }
    Ok(request)
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
async fn read_text(socket: &mut Socket) -> Result<String, String> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => return Ok(text),
                Some(Ok(Message::Ping(bytes))) => socket
                    .send(Message::Pong(bytes))
                    .await
                    .map_err(|_| "REMOTE_MCP_RELAY_DISCONNECTED".to_string())?,
                Some(Ok(Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) | None => {
                    return Err("REMOTE_MCP_RELAY_DISCONNECTED".into())
                }
                Some(Err(_)) => return Err("REMOTE_MCP_RELAY_DISCONNECTED".into()),
                _ => return Err("REMOTE_MCP_RELAY_PACKET_INVALID".into()),
            }
        }
    })
    .await
    .map_err(|_| "REMOTE_MCP_RELAY_TIMEOUT".to_string())?
}
fn verify_presence_ack(
    packet: &str,
    pin: &PinnedServerContext<'_>,
    challenge_id: Uuid,
    device_sequence: u64,
    last_server_sequence: u64,
    now: u64,
    tool_names: &[&str],
) -> Result<crate::mesh_rc72_signed_server_qa::VerifiedServerNotice, String> {
    if packet.len() > 24_576 {
        return Err("REMOTE_MCP_RELAY_PACKET_INVALID".into());
    }
    let doc: serde_json::Value =
        serde_json::from_str(packet).map_err(|_| "REMOTE_MCP_RELAY_PACKET_INVALID".to_string())?;
    if doc["type"] != "rc69.presence.accepted"
        || doc["serverKid"].as_str() != Some(pin.kid)
        || doc["sessionId"].as_str() != Some(pin.session_id.to_string().as_str())
        || doc["acceptedSequence"].as_u64() != Some(device_sequence)
        || doc["remoteExecutionAllowed"] != false
        || doc["nativeToolNames"] != serde_json::json!(tool_names)
    {
        return Err("REMOTE_MCP_RELAY_PACKET_INVALID".into());
    }
    let proof = doc["serverProofJws"]
        .as_str()
        .ok_or("REMOTE_MCP_RELAY_PACKET_INVALID")?;
    let mut verified = verify_signed_server_notice(
        proof,
        pin,
        ExpectedServerNotice::PresenceAccepted {
            challenge_id,
            device_sequence,
        },
        last_server_sequence,
        now,
    )
    .map_err(str::to_owned)?;
    // Unsigned compatibility metadata may only shorten an authenticated lease,
    // never extend it. The server can shorten this after a fresh consent check.
    let expires = doc["expiresAtMs"]
        .as_u64()
        .filter(|expires| *expires > now)
        .ok_or("REMOTE_MCP_RELAY_HEARTBEAT_EXPIRED")?;
    verified.expires_at_ms = verified.expires_at_ms.min(expires);
    Ok(verified)
}

/// The connector ends every connection together with the sign-in. One that is about to
/// expire is renewed first.
async fn session_token(owner_generation: u64) -> Result<Zeroizing<String>, String> {
    let denied = |error: anyhow::Error| {
        let error =
            crate::github_app_auth::AuthorityCheckError::from_session(&error, "safe session error");
        if error.is_unavailable() {
            "REMOTE_MCP_RELAY_UNAVAILABLE".to_string()
        } else {
            "REMOTE_MCP_RELAY_LOGIN_REQUIRED".to_string()
        }
    };
    let token = crate::ensure_supabase_access_token().await;
    let token = Zeroizing::new(token.map_err(denied)?);
    if !crate::remote_mcp_mfa::expires_soon(&token) {
        return Ok(token);
    }
    crate::replace_rejected_supabase_access_token(&token, owner_generation)
        .await
        .map(Zeroizing::new)
        .map_err(denied)
}

/// What a connection for project questions needs from the running app.
struct Live<'a> {
    link: Link,
    clock: Clock,
    ticket: &'a Ticket,
    projects: &'a [git_status::ApprovedProject],
    key: &'a SigningKey,
}
impl project_session::Host for Live<'_> {
    fn now(&self) -> Result<u64, String> {
        self.clock.now()
    }
    fn current(&self) -> Result<(), String> {
        self.link.current()
    }
    fn confirmed(&self, now: u64, expires: u64) -> Result<(), String> {
        let (now, expires) = (self.clock.local(now), self.clock.local(expires));
        publish_ack(self.link, now, expires, self.ticket, self.projects)
    }
    fn available(&self, project: &git_status::ApprovedProject) -> bool {
        let registry = crate::project_registry::project_registry_load();
        registry
            .ok()
            .flatten()
            .is_some_and(|registry| git_status::verify_registered_root(&registry, project).is_ok())
    }
    fn answered(&self, reading: project_session::Reading) {
        let done = match reading.tool {
            "katosync_run_command" => Some("Befehl aus einem Chat"),
            "katosync_stop_command" => Some("Von einem Chat beendet"),
            _ => None,
        };
        if let Some(done) = done {
            let result = reading.error_code.map(|code| format!(" ({code})"));
            let (project, command) = (&reading.project_id, &reading.subject);
            let result = result.unwrap_or_default();
            let _ = crate::write_log("mcp", &format!("{done}: {project}, {command}{result}"));
        }
        let mut relays = relays();
        let runtime = relays.clients.get_mut(&self.link.client);
        if let Some(r) = runtime.filter(|r| r.generation == self.link.generation) {
            list(&mut r.readings, reading, self.clock);
        }
    }
    fn work(
        &self,
        project: &git_status::ApprovedProject,
        call: project_contract::Call,
        budget: project_contract::Budget,
    ) -> impl std::future::Future<Output = Result<project_contract::Answer, project_contract::Failure>>
           + Send
           + 'static {
        let (link, owner, key) = (self.link, self.ticket.owner_id, self.key.clone());
        let chat = project_runs::Chat {
            runs: &RUNS,
            owner,
            client: link.client,
            approved: Box::new(move || approved_while(link, owner, &key)),
        };
        project_tools::run(chat, project.clone(), call, budget)
    }
}

/// Waiting for a command asks for its output again and again. That is one reading.
fn list(
    readings: &mut VecDeque<project_session::Reading>,
    reading: project_session::Reading,
    clock: Clock,
) {
    let at = clock.local(reading.at);
    let reading = project_session::Reading { at, ..reading };
    if readings
        .front()
        .is_some_and(|last| project_session::Reading { at, ..last.clone() } == reading)
    {
        readings.pop_front();
    }
    readings.push_front(reading);
    readings.truncate(MAX_READINGS);
}

/// The owner as the sign-in service confirms them now, and the key of this device.
async fn owner_and_key() -> Result<(Uuid, SigningKey), String> {
    let owner_string = tokio::time::timeout(
        AUTH_TIMEOUT,
        crate::github_app_auth::verified_katosync_user_classified(),
    )
    .await
    .map_err(|_| "REMOTE_MCP_RELAY_TIMEOUT".to_string())?
    .map_err(|error| {
        if error.is_unavailable() {
            "REMOTE_MCP_RELAY_UNAVAILABLE".to_string()
        } else {
            "REMOTE_MCP_RELAY_LOGIN_REQUIRED".to_string()
        }
    })?;
    let owner = Uuid::parse_str(&owner_string)
        .map_err(|_| "REMOTE_MCP_RELAY_LOGIN_REQUIRED".to_string())?;
    let key = crate::mesh_identity::existing_identity(&owner_string)
        .map_err(|_| "REMOTE_MCP_RELAY_DEVICE_NOT_ENROLLED".to_string())?;
    Ok((owner, key))
}

async fn session(
    link: Link,
    projects: &[git_status::ApprovedProject],
    allow_terminal_profiles: bool,
    to_remember: &mut bool,
) -> Result<(), String> {
    link.current()?;
    let (owner, key) = owner_and_key().await?;
    if std::mem::take(to_remember) {
        remember(link, owner, &key, projects);
    }
    let token = tokio::time::timeout(AUTH_TIMEOUT, session_token(link.owner_generation))
        .await
        .map_err(|_| "REMOTE_MCP_RELAY_TIMEOUT".to_string())??;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| "REMOTE_MCP_RELAY_UNAVAILABLE".to_string())?;
    let device = own_device(&client, &token, owner, &key).await?;
    link.current()?;
    let asked = now_ms()?;
    let response = for_client(client.post(format!("{HOST}/api/device-relay/ticket")), Some(link.client))
        .bearer_auth(token.as_str())
        .json(&if projects.is_empty() { serde_json::json!({"deviceId":device}) }
            else {
                let mut body = serde_json::json!({"deviceId":device,"projectTools":true,"projectIds":projects.iter().map(|project| &project.id).collect::<Vec<_>>()});
                if allow_terminal_profiles { body["allowTerminalProfiles"] = serde_json::Value::Bool(true); }
                body
            })
        .send()
        .await
        .map_err(|_| "REMOTE_MCP_RELAY_UNAVAILABLE".to_string())?;
    if !response.status().is_success() {
        return Err(http_error(response.status()));
    }
    let ticket: Ticket = serde_json::from_slice(&bounded_body(response).await?)
        .map_err(|_| "REMOTE_MCP_RELAY_RESPONSE_INVALID".to_string())?;
    let clock = Clock::from_ticket(&ticket, asked, now_ms()?);
    valid_ticket_with_profiles(
        &ticket,
        link.client,
        owner,
        device,
        &key,
        clock.now()?,
        projects,
        allow_terminal_profiles,
    )?;
    let renew_at = renewal_deadline(&ticket);
    if clock.now()? >= renew_at {
        // A nearly expired actor JWT may legitimately yield a short ticket.
        // Wait for that bounded expiry before re-verification/rotation, instead
        // of minting unused tickets in a tight loop or sending an overlong frame.
        let wait = ticket
            .expires_at_ms
            .saturating_sub(clock.now()?)
            .min(FRESH_MS);
        tokio::time::sleep(Duration::from_millis(wait.saturating_add(100))).await;
        link.current()?;
        return Ok(());
    }
    link.current()?;
    let (kid, verifying_key) = server_key()?;
    let pin = PinnedServerContext {
        kid: &kid,
        verifying_key,
        owner_id: owner,
        tenant_id: ticket.tenant_id,
        grant_id: ticket.grant_id,
        device_id: device,
        session_id: ticket.session_id,
    };
    let request = websocket_request(&ticket, link.client, owner, device, token.as_str())?;
    link.current()?;
    let (mut socket, _) = tokio::time::timeout(
        Duration::from_secs(7),
        connect_async_with_config(
            request,
            Some(crate::mesh_rc70_outbound_wss_qa::bounded_ws_config()),
            false,
        ),
    )
    .await
    .map_err(|_| "REMOTE_MCP_RELAY_TIMEOUT".to_string())?
    .map_err(|_| "REMOTE_MCP_RELAY_DISCONNECTED".to_string())?;
    let packet = read_text(&mut socket).await?;
    let notice = verify_rc70_challenge_packet(
        &packet,
        &pin,
        ticket.challenge_id,
        ticket.revoke_epoch,
        0,
        clock.now()?,
    )
    .map_err(str::to_owned)?;
    if ticket.project_tools {
        let host = Live {
            link,
            clock,
            ticket: &ticket,
            projects,
            key: &key,
        };
        let session = project_session::Session {
            host,
            client: link.client,
            ticket: &ticket,
            pin: &pin,
            key: &key,
            projects,
        };
        return project_session::run(session, socket, notice.server_sequence).await;
    }
    let mut last_server_sequence = notice.server_sequence;
    let start_wall = clock.now()?;
    let start_mono = Instant::now();
    let mut sequence = 1_u64;
    let tool_names: Vec<&str> = ticket
        .native_tool_names
        .iter()
        .map(String::as_str)
        .collect();
    let mut seen_requests = HashSet::new();
    let mut next_heartbeat = start_wall;
    let mut lease_expires = 0_u64;
    let mut pending_presence: Option<(u64, u64)> = None;
    let mut pending_result: Option<(Uuid, u64, u64)> = None;
    loop {
        link.current()?;
        let now = clock.now()?;
        let elapsed = start_mono.elapsed().as_millis() as u64;
        if renewal_due(now, start_wall, elapsed, renew_at)? {
            let _ = tokio::time::timeout(Duration::from_secs(1), socket.close(None)).await;
            return Ok(());
        }
        if pending_presence.is_some_and(|(_, sent)| now.saturating_sub(sent) >= 10_000)
            || pending_result.is_some_and(|(_, _, sent)| now.saturating_sub(sent) >= 10_000)
        {
            return Err("REMOTE_MCP_RELAY_TIMEOUT".into());
        }
        if now >= next_heartbeat && pending_presence.is_none() {
            let sent_sequence = sequence;
            let frame = sign_presence_jws(
                &PresenceContext {
                    owner_id: owner,
                    tenant_id: ticket.tenant_id,
                    grant_id: ticket.grant_id,
                    device_id: device,
                    session_id: ticket.session_id,
                    request_id: Uuid::new_v4(),
                    challenge_id: ticket.challenge_id,
                    key_id: &ticket.device_key_id,
                    sequence: sent_sequence,
                    issued_at_ms: now as i64,
                    challenge_expires_at_ms: ticket.expires_at_ms as i64,
                    revoke_epoch: ticket.revoke_epoch,
                    native_tool_names: &tool_names,
                },
                &key,
            )
            .map_err(str::to_owned)?;
            tokio::time::timeout(Duration::from_secs(5), socket.send(Message::Text(frame)))
                .await
                .map_err(|_| "REMOTE_MCP_RELAY_TIMEOUT".to_string())?
                .map_err(|_| "REMOTE_MCP_RELAY_DISCONNECTED".to_string())?;
            pending_presence = Some((sent_sequence, now));
            sequence = sequence
                .checked_add(1)
                .ok_or("REMOTE_MCP_RELAY_SEQUENCE_INVALID")?;
            next_heartbeat = now.saturating_add(5_000);
        }
        // Keep consuming signed requests between heartbeats, instead of sleeping
        // through a server dispatch. No concurrent Git process is admitted.
        let wake_ms = if pending_presence.is_some() {
            1_000
        } else {
            next_heartbeat.saturating_sub(now).max(1).min(1_000)
        };
        let packet = match tokio::time::timeout(
            Duration::from_millis(wake_ms),
            read_text(&mut socket),
        )
        .await
        {
            Ok(packet) => packet?,
            Err(_) => continue,
        };
        let received = clock.now()?;
        link.current()?;
        // A packet can arrive after the pre-read boundary check. Rotate the
        // expired session before interpreting it as an authority violation.
        if renewal_due(
            received,
            start_wall,
            start_mono.elapsed().as_millis() as u64,
            renew_at,
        )? {
            let _ = tokio::time::timeout(Duration::from_secs(1), socket.close(None)).await;
            return Ok(());
        }
        if let Ok(doc) = serde_json::from_str::<serde_json::Value>(&packet) {
            match doc["type"].as_str() {
                Some("rc69.presence.accepted") => {
                    let (device_sequence, sent) = pending_presence
                        .take()
                        .ok_or("REMOTE_MCP_RELAY_PACKET_INVALID")?;
                    let accepted = verify_presence_ack(
                        &packet,
                        &pin,
                        ticket.challenge_id,
                        device_sequence,
                        last_server_sequence,
                        received,
                        &tool_names,
                    )?;
                    last_server_sequence = accepted.server_sequence;
                    lease_expires = accepted
                        .expires_at_ms
                        .min(ticket.expires_at_ms)
                        .min(sent.saturating_add(FRESH_MS));
                    let (at, until) = (clock.local(received), clock.local(lease_expires));
                    publish_ack(link, at, until, &ticket, projects)?;
                }
                Some("rc69.result.accepted") => {
                    let (request_id, device_sequence, _) = pending_result
                        .take()
                        .ok_or("REMOTE_MCP_RELAY_PACKET_INVALID")?;
                    if doc["requestId"].as_str() != Some(request_id.to_string().as_str())
                        || doc["acceptedSequence"].as_u64() != Some(device_sequence)
                        || doc["serverKid"].as_str() != Some(pin.kid)
                    {
                        return Err("REMOTE_MCP_RELAY_PACKET_INVALID".into());
                    }
                    let verified = verify_signed_server_notice(
                        doc["serverProofJws"]
                            .as_str()
                            .ok_or("REMOTE_MCP_RELAY_PACKET_INVALID")?,
                        &pin,
                        ExpectedServerNotice::ResultAccepted {
                            request_id,
                            device_sequence,
                        },
                        last_server_sequence,
                        received,
                    )
                    .map_err(str::to_owned)?;
                    last_server_sequence = verified.server_sequence;
                }
                _ => return Err("REMOTE_MCP_RELAY_PACKET_INVALID".into()),
            }
            continue;
        }
        if pending_result.is_some() || projects.is_empty() {
            return Err("REMOTE_MCP_GIT_REQUEST_REJECTED".into());
        }
        if lease_expires <= received {
            return Err("REMOTE_MCP_RELAY_HEARTBEAT_EXPIRED".into());
        }
        let authority = git_status::DispatchAuthority {
            client_id: link.client,
            revision: ticket
                .authority_revision
                .as_deref()
                .ok_or("REMOTE_MCP_RELAY_TICKET_SCOPE_INVALID")?,
        };
        let terminal = if terminal_profile::is_terminal_request(&packet) {
            if !allow_terminal_profiles
                || !ticket
                    .native_tool_names
                    .iter()
                    .any(|t| t == crate::remote_mcp_terminal::TOOL)
            {
                return Err("REMOTE_MCP_TERMINAL_REQUEST_REJECTED".into());
            }
            Some(
                terminal_profile::verify_request(
                    &packet,
                    &pin,
                    &authority,
                    last_server_sequence,
                    received,
                    ticket.expires_at_ms,
                    projects,
                    &seen_requests,
                )
                .map_err(str::to_owned)?,
            )
        } else {
            None
        };
        let (request_id, request_sequence, request_deadline, project_id) =
            if let Some(request) = &terminal {
                (
                    request.request_id,
                    request.sequence,
                    request.execution_deadline_ms,
                    request.project_id.clone(),
                )
            } else {
                let request = git_status::verify_request(
                    &packet,
                    &pin,
                    &authority,
                    last_server_sequence,
                    received,
                    ticket.expires_at_ms,
                    projects,
                    &seen_requests,
                )
                .map_err(str::to_owned)?;
                (
                    request.request_id,
                    request.sequence,
                    request.execution_deadline_ms,
                    request.project_id,
                )
            };
        // Request und lokale Einmalfreigabe werden vor dem Prozessstart verbraucht.
        last_server_sequence = request_sequence;
        seen_requests.insert(request_id);
        let project = projects
            .iter()
            .find(|project| project.id == project_id)
            .ok_or("REMOTE_MCP_GIT_PROJECT_NOT_SELECTED")?;
        let registry = crate::project_registry::project_registry_load()
            .map_err(|_| "REMOTE_MCP_GIT_REGISTRY_INVALID".to_string())?
            .ok_or("REMOTE_MCP_GIT_REGISTRY_INVALID")?;
        git_status::verify_registered_root(&registry, project).map_err(str::to_owned)?;
        let execution_expires = request_deadline
            .min(ticket.expires_at_ms)
            .min(lease_expires)
            .min(renew_at);
        link.current()?;
        enum NativeResult {
            Git(crate::mesh_rc69_readonly_qa::NativeGitStatus),
            Terminal(terminal_profile::ProfileResult),
        }
        let result = if let Some(request) = &terminal {
            let scope = terminal_review_scope(link.client, &project.id)?;
            if scope.relay_generation != link.generation
                || scope.owner_generation != link.owner_generation
                || scope.owner_id != owner
                || scope.tenant_id != ticket.tenant_id
                || scope.grant_id != ticket.grant_id
                || scope.device_id != device
                || scope.oauth_client_id != authority.client_id
                || scope.authority_revision != authority.revision
                || scope.root != project.root
            {
                return Err("REMOTE_MCP_TERMINAL_REQUEST_REJECTED".into());
            }
            crate::remote_mcp_terminal::consume(
                &scope,
                &crate::remote_mcp_terminal::DispatchConsent {
                    operation_id: request.operation_id,
                    arguments_sha256: &request.arguments_sha256,
                    device_proof_sha256: &request.device_proof_sha256,
                    approval_expires_at: request.approval_expires_at,
                },
                now_ms()?,
            )?;
            link.current()?;
            NativeResult::Terminal(
                terminal_profile::run(
                    project,
                    request.operation_id,
                    remaining_execution_ms(execution_expires, clock.now()?)?,
                )
                .await
                .map_err(str::to_owned)?,
            )
        } else {
            NativeResult::Git(
                git_status::read_status(
                    project,
                    remaining_execution_ms(execution_expires, clock.now()?)?,
                )
                .await
                .map_err(str::to_owned)?,
            )
        };
        link.current()?;
        let completed = clock.now()?;
        if completed >= execution_expires
            || start_wall
                .saturating_add(start_mono.elapsed().as_millis() as u64)
                .abs_diff(completed)
                > 5_000
        {
            return Err("REMOTE_MCP_GIT_DEADLINE".into());
        }
        let registry = crate::project_registry::project_registry_load()
            .map_err(|_| "REMOTE_MCP_GIT_REGISTRY_INVALID".to_string())?
            .ok_or("REMOTE_MCP_GIT_REGISTRY_INVALID")?;
        git_status::verify_registered_root(&registry, project).map_err(str::to_owned)?;
        let result_sequence = sequence;
        let result_context = PresenceContext {
            owner_id: owner,
            tenant_id: ticket.tenant_id,
            grant_id: ticket.grant_id,
            device_id: device,
            session_id: ticket.session_id,
            request_id,
            challenge_id: ticket.challenge_id,
            key_id: &ticket.device_key_id,
            sequence: result_sequence,
            issued_at_ms: completed as i64,
            challenge_expires_at_ms: ticket.expires_at_ms as i64,
            revoke_epoch: ticket.revoke_epoch,
            native_tool_names: &tool_names,
        };
        let receipt = match result {
            NativeResult::Git(result) => crate::mesh_rc69_result_qa::sign_git_status_result_jws(
                &result_context,
                &result,
                &key,
            ),
            NativeResult::Terminal(result) => {
                terminal_profile::sign_result(&result_context, &result, &key)
            }
        }
        .map_err(str::to_owned)?;
        link.current()?;
        let sending = clock.now()?;
        if renewal_due(
            sending,
            start_wall,
            start_mono.elapsed().as_millis() as u64,
            renew_at,
        )? {
            return Err("REMOTE_MCP_GIT_DEADLINE".into());
        }
        // Do not pass a zero timeout to a ready send future: it can still be
        // polled successfully after the deadline has already elapsed.
        let send_ms = remaining_execution_ms(execution_expires, sending)?.min(5_000);
        tokio::time::timeout(
            Duration::from_millis(send_ms),
            socket.send(Message::Text(receipt)),
        )
        .await
        .map_err(|_| "REMOTE_MCP_GIT_DEADLINE".to_string())?
        .map_err(|_| "REMOTE_MCP_RELAY_DISCONNECTED".to_string())?;
        pending_result = Some((request_id, result_sequence, completed));
        sequence = sequence
            .checked_add(1)
            .ok_or("REMOTE_MCP_RELAY_SEQUENCE_INVALID")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn connector_fixture() -> serde_json::Value {
        serde_json::from_str(include_str!("../tests/fixtures/beta4_relay_wire.json")).unwrap()
    }

    #[test]
    fn late_packet_rotates_before_dispatch_using_wall_and_monotonic_time() {
        assert!(!renewal_due(129_999, 100_000, 29_999, 130_000).unwrap());
        assert!(renewal_due(130_000, 100_000, 30_000, 130_000).unwrap());
        assert!(renewal_due(129_999, 100_000, 30_001, 130_000).unwrap());
        assert!(renewal_due(99_999, 100_000, 1, 130_000).is_err());
        assert!(renewal_due(135_001, 100_000, 30_000, 140_000).is_err());
    }

    #[test]
    fn expired_send_never_gets_a_zero_budget_or_a_permanent_consent_error() {
        assert_eq!(remaining_execution_ms(100, 99).unwrap(), 1);
        assert!(remaining_execution_ms(100, 100).is_err());
        assert!(remaining_execution_ms(100, 101).is_err());
        assert!(transient("REMOTE_MCP_GIT_DEADLINE"));
        assert!(!transient("REMOTE_MCP_GIT_REQUEST_REJECTED"));
    }

    #[test]
    fn production_connector_git_fixture_matches_native_scope_and_signed_result() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/beta4_native_read_wire.json"
        ))
        .unwrap();
        let now = fixture["nowMs"].as_u64().unwrap();
        let ticket: Ticket = serde_json::from_value(fixture["ticket"].clone()).unwrap();
        let device_key =
            SigningKey::from_bytes(&[fixture["deviceSeedByte"].as_u64().unwrap() as u8; 32]);
        let registry = serde_json::json!({"schemaVersion":1,"projects":[{"id":"katosync","rootPath":std::env::temp_dir(),"focus":{"status":"active"}}]});
        let projects = git_status::approve_projects(&registry, &["katosync".into()]).unwrap();
        valid_ticket(
            &ticket,
            ticket.owner_id,
            ticket.device_id,
            &device_key,
            now,
            &projects,
        )
        .unwrap();
        assert!(valid_ticket(
            &ticket,
            ticket.owner_id,
            ticket.device_id,
            &device_key,
            now,
            &[]
        )
        .is_err());
        let bytes: [u8; 32] = URL_SAFE_NO_PAD
            .decode(fixture["serverPin"]["x"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let pin = PinnedServerContext {
            kid: fixture["serverPin"]["kid"].as_str().unwrap(),
            verifying_key: VerifyingKey::from_bytes(&bytes).unwrap(),
            owner_id: ticket.owner_id,
            tenant_id: ticket.tenant_id,
            grant_id: ticket.grant_id,
            device_id: ticket.device_id,
            session_id: ticket.session_id,
        };
        let challenge = verify_rc70_challenge_packet(
            &fixture["challenge"].to_string(),
            &pin,
            ticket.challenge_id,
            ticket.revoke_epoch,
            0,
            now + 200,
        )
        .unwrap();
        let ack = verify_presence_ack(
            &fixture["ack"].to_string(),
            &pin,
            ticket.challenge_id,
            1,
            challenge.server_sequence,
            now + 1100,
            &[git_status::TOOL],
        )
        .unwrap();
        let authority = git_status::DispatchAuthority {
            client_id: ticket.oauth_client_id.unwrap(),
            revision: ticket.authority_revision.as_deref().unwrap(),
        };
        let request = git_status::verify_request(
            fixture["gitRequestJws"].as_str().unwrap(),
            &pin,
            &authority,
            ack.server_sequence,
            now + 1600,
            ticket.expires_at_ms,
            &projects,
            &HashSet::new(),
        )
        .unwrap();
        assert_eq!(request.project_id, "katosync");
        assert!(git_status::verify_request(
            fixture["gitRequestJws"].as_str().unwrap(),
            &pin,
            &git_status::DispatchAuthority {
                client_id: Uuid::new_v4(),
                revision: authority.revision
            },
            ack.server_sequence,
            now + 1600,
            ticket.expires_at_ms,
            &projects,
            &HashSet::new()
        )
        .is_err());
        assert!(git_status::verify_request(
            fixture["gitRequestJws"].as_str().unwrap(),
            &pin,
            &git_status::DispatchAuthority {
                client_id: authority.client_id,
                revision: &"f".repeat(64)
            },
            ack.server_sequence,
            now + 1600,
            ticket.expires_at_ms,
            &projects,
            &HashSet::new()
        )
        .is_err());
        let result = crate::mesh_rc69_readonly_qa::NativeGitStatus {
            project_id: "katosync".into(),
            head_sha: "a".repeat(40),
            branch: "beta/native-read".into(),
            dirty: false,
            provenance: "local_git_verified_root",
        };
        let receipt = crate::mesh_rc69_result_qa::sign_git_status_result_jws(
            &PresenceContext {
                owner_id: ticket.owner_id,
                tenant_id: ticket.tenant_id,
                grant_id: ticket.grant_id,
                device_id: ticket.device_id,
                session_id: ticket.session_id,
                request_id: request.request_id,
                challenge_id: ticket.challenge_id,
                key_id: &ticket.device_key_id,
                sequence: 2,
                issued_at_ms: (now + 1800) as i64,
                challenge_expires_at_ms: ticket.expires_at_ms as i64,
                revoke_epoch: ticket.revoke_epoch,
                native_tool_names: &[git_status::TOOL],
            },
            &result,
            &device_key,
        )
        .unwrap();
        assert_eq!(receipt, fixture["gitResultJws"].as_str().unwrap());
        let accepted = verify_signed_server_notice(
            fixture["resultAck"]["serverProofJws"].as_str().unwrap(),
            &pin,
            ExpectedServerNotice::ResultAccepted {
                request_id: request.request_id,
                device_sequence: 2,
            },
            request.sequence,
            now + 2100,
        )
        .unwrap();
        assert_eq!(accepted.server_sequence, 4);
    }

    #[test]
    fn actual_connector_codecs_match_native_ticket_challenge_heartbeat_and_ack() {
        let fixture = connector_fixture();
        let now = fixture["nowMs"].as_u64().unwrap();
        let ticket: Ticket = serde_json::from_value(fixture["ticket"].clone()).unwrap();
        let key = SigningKey::from_bytes(&[fixture["deviceSeedByte"].as_u64().unwrap() as u8; 32]);
        valid_ticket(&ticket, ticket.owner_id, ticket.device_id, &key, now, &[]).unwrap();
        assert_eq!(renewal_deadline(&ticket), now + 30_000);
        let bytes: [u8; 32] = URL_SAFE_NO_PAD
            .decode(fixture["serverPin"]["x"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        let pin = PinnedServerContext {
            kid: fixture["serverPin"]["kid"].as_str().unwrap(),
            verifying_key: VerifyingKey::from_bytes(&bytes).unwrap(),
            owner_id: ticket.owner_id,
            tenant_id: ticket.tenant_id,
            grant_id: ticket.grant_id,
            device_id: ticket.device_id,
            session_id: ticket.session_id,
        };
        let challenge = verify_rc70_challenge_packet(
            &fixture["challenge"].to_string(),
            &pin,
            ticket.challenge_id,
            ticket.revoke_epoch,
            0,
            now + 200,
        )
        .unwrap();
        assert_eq!(challenge.server_sequence, 1);
        let presence = sign_presence_jws(
            &PresenceContext {
                owner_id: ticket.owner_id,
                tenant_id: ticket.tenant_id,
                grant_id: ticket.grant_id,
                device_id: ticket.device_id,
                session_id: ticket.session_id,
                request_id: Uuid::parse_str(fixture["deviceRequestId"].as_str().unwrap()).unwrap(),
                challenge_id: ticket.challenge_id,
                key_id: &ticket.device_key_id,
                sequence: 1,
                issued_at_ms: (now + 500) as i64,
                challenge_expires_at_ms: ticket.expires_at_ms as i64,
                revoke_epoch: ticket.revoke_epoch,
                native_tool_names: &[],
            },
            &key,
        )
        .unwrap();
        assert_eq!(presence, fixture["devicePresenceJws"].as_str().unwrap());
        let accepted = verify_presence_ack(
            &fixture["ack"].to_string(),
            &pin,
            ticket.challenge_id,
            1,
            challenge.server_sequence,
            now + 1100,
            &[],
        )
        .unwrap();
        assert_eq!(accepted.server_sequence, 2);
        assert_eq!(accepted.expires_at_ms, now + 15_500);
        assert!(verify_presence_ack(
            &fixture["ack"].to_string(),
            &pin,
            ticket.challenge_id,
            1,
            2,
            now + 1100,
            &[],
        )
        .is_err());

        let mut shortened = fixture["ack"].clone();
        shortened["expiresAtMs"] = serde_json::json!(now + 2500);
        assert_eq!(
            verify_presence_ack(
                &shortened.to_string(),
                &pin,
                ticket.challenge_id,
                1,
                1,
                now + 1100,
                &[],
            )
            .unwrap()
            .expires_at_ms,
            now + 2500
        );
        shortened["expiresAtMs"] = serde_json::json!(now + 120_000);
        assert_eq!(
            verify_presence_ack(
                &shortened.to_string(),
                &pin,
                ticket.challenge_id,
                1,
                1,
                now + 1100,
                &[],
            )
            .unwrap()
            .expires_at_ms,
            now + 16_000
        );
    }

    #[test]
    fn ticket_rejects_noncanonical_header_material_and_renews_before_full_heartbeat_expires() {
        let fixture = connector_fixture();
        let now = fixture["nowMs"].as_u64().unwrap();
        let key = SigningKey::from_bytes(&[19; 32]);
        let mut ticket: Ticket = serde_json::from_value(fixture["ticket"].clone()).unwrap();
        ticket.ticket = "B".repeat(64);
        assert!(valid_ticket(&ticket, ticket.owner_id, ticket.device_id, &key, now, &[]).is_err());
        ticket.ticket = "b".repeat(64);
        ticket.expires_at_ms = now + 14_000;
        ticket.ticket_expires_at_ms = ticket.expires_at_ms;
        ticket.readmit_at_ms = now + 9_000;
        valid_ticket(&ticket, ticket.owner_id, ticket.device_id, &key, now, &[]).unwrap();
        assert!(renewal_deadline(&ticket) <= now);
    }

    #[test]
    fn ticket_of_another_client_or_without_a_client_is_rejected() {
        let fixture = connector_fixture();
        let now = fixture["nowMs"].as_u64().unwrap();
        let key = SigningKey::from_bytes(&[19; 32]);
        let mut ticket: Ticket = serde_json::from_value(fixture["ticket"].clone()).unwrap();
        let client = ticket.oauth_client_id.unwrap();
        let check = |ticket: &Ticket, client| {
            let (owner, device) = (ticket.owner_id, ticket.device_id);
            valid_ticket_with_profiles(ticket, client, owner, device, &key, now, &[], false)
        };
        assert!(check(&ticket, client).is_ok());
        assert!(check(&ticket, Uuid::new_v4()).is_err());
        ticket.oauth_client_id = None;
        assert!(check(&ticket, client).is_err());
    }

    #[test]
    fn a_wrong_clock_is_corrected_only_when_the_ticket_proves_it() {
        let mut ticket: Ticket =
            serde_json::from_value(connector_fixture()["ticket"].clone()).unwrap();
        let issued = 1_800_000_000_000;
        ticket.ticket_expires_at_ms = issued + TICKET_MS;
        ticket.expires_at_ms = issued + 45_000;
        let offset =
            |ticket: &Ticket, asked, answered| Clock::from_ticket(ticket, asked, answered).offset;
        // Issued between the question and the answer: nothing shows that this clock is wrong.
        for (asked, answered) in [
            (issued, issued),
            (issued - 900, issued + 20),
            (issued - 10, issued + 4_000),
        ] {
            assert_eq!(offset(&ticket, asked, answered), 0);
        }
        assert_eq!(offset(&ticket, issued - 120_300, issued - 120_000), 120_000);
        assert_eq!(
            offset(&ticket, issued + 600_000, issued + 600_400),
            -600_400
        );
        let clock = Clock { offset: 120_000 };
        assert_eq!(clock.local(issued), issued - 120_000);
        let (before, now) = (now_ms().unwrap(), clock.now().unwrap());
        assert!((before + 120_000..=now_ms().unwrap() + 120_000).contains(&now));
        // The end of an approval shortens the ticket and hides when it was issued.
        ticket.expires_at_ms = ticket.ticket_expires_at_ms;
        assert_eq!(offset(&ticket, issued + 600_000, issued + 600_400), 0);
    }

    #[test]
    fn a_project_ticket_lasts_longer_only_with_approved_projects_and_known_tools() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/beta4_native_read_wire.json"
        ))
        .unwrap();
        let now = fixture["nowMs"].as_u64().unwrap();
        let key = SigningKey::from_bytes(&[fixture["deviceSeedByte"].as_u64().unwrap() as u8; 32]);
        let registry = serde_json::json!({"schemaVersion":1,"projects":[{"id":"katosync","rootPath":std::env::temp_dir(),"focus":{"status":"active"}}]});
        let projects = git_status::approve_projects(&registry, &["katosync".into()]).unwrap();
        let mut project = fixture["ticket"].clone();
        for (name, value) in [
            ("projectTools", serde_json::json!(true)),
            (
                "nativeToolNames",
                serde_json::json!([
                    "katosync_list_projects",
                    "katosync_git_status",
                    "katosync_read_file",
                    "katosync_future"
                ]),
            ),
            ("expiresAtMs", serde_json::json!(now + PROJECT_SESSION_MS)),
            (
                "readmitAtMs",
                serde_json::json!(now + PROJECT_SESSION_MS - 60_000),
            ),
        ] {
            project[name] = value;
        }
        let check = |ticket: &serde_json::Value, projects: &[git_status::ApprovedProject]| {
            let ticket: Ticket = serde_json::from_value(ticket.clone()).unwrap();
            valid_ticket(
                &ticket,
                ticket.owner_id,
                ticket.device_id,
                &key,
                now,
                projects,
            )
        };
        check(&project, &projects).unwrap();
        assert!(check(&project, &[]).is_err());
        let ticket: Ticket = serde_json::from_value(project.clone()).unwrap();
        assert_eq!(
            project_session::known_tools(&ticket),
            ["katosync_git_status", "katosync_read_file"]
        );
        assert_eq!(renewal_deadline(&ticket), now + PROJECT_SESSION_MS - 60_000);
        for (name, value) in [
            (
                "expiresAtMs",
                serde_json::json!(now + PROJECT_SESSION_MS + 1),
            ),
            ("projectTools", serde_json::json!(false)),
            ("nativeToolNames", serde_json::json!([])),
            ("nativeToolNames", serde_json::json!(["katosync_future"])),
            ("admittedProjectIds", serde_json::json!(["other"])),
            ("authorityRevision", serde_json::json!("short")),
        ] {
            let mut changed = project.clone();
            changed[name] = value;
            assert!(check(&changed, &projects).is_err(), "{name}");
        }
        // A ticket for less stays as short as before, and none answers questions without a project.
        let mut plain = fixture["ticket"].clone();
        check(&plain, &projects).unwrap();
        plain["expiresAtMs"] = serde_json::json!(now + 45_001);
        assert!(check(&plain, &projects).is_err());
        let mut status = fixture["ticket"].clone();
        for name in ["nativeToolNames", "admittedProjectIds"] {
            status[name] = serde_json::json!([]);
        }
        check(&status, &[]).unwrap();
        status["projectTools"] = serde_json::json!(true);
        assert!(check(&status, &[]).is_err());
    }

    /// Tests about running connections would otherwise end each other's.
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn a_remembered_connection_comes_back_until_the_owner_ends_it() {
        let _alone = ONE_AT_A_TIME.lock().await;
        let folder = std::env::temp_dir().join(format!("katosync-restore-{}", Uuid::new_v4()));
        let drive = folder.join("zwei");
        for name in ["eins", "zwei"] {
            std::fs::create_dir_all(folder.join(name)).unwrap();
        }
        let row = |id: &str| serde_json::json!({"id":id,"rootPath":folder.join(id),"focus":{"status":"active"}});
        let registry = serde_json::json!({"schemaVersion":1,"projects":[row("eins"),row("zwei")]});
        let both = ["eins".to_owned(), "zwei".to_owned()];
        let projects = git_status::approve_projects(&registry, &both).unwrap();
        let key = SigningKey::from_bytes(&[5; 32]);
        let (owner, client) = (Uuid::new_v4(), Uuid::new_v4());
        let started = std::cell::RefCell::new(Vec::new());
        let start = |link: Link, projects: Vec<git_status::ApprovedProject>| {
            begin(link, ids(&projects), std::future::pending()).unwrap();
            started.borrow_mut().push(ids(&projects));
        };
        // What was started, and whether the sign-in service had to be asked for it.
        let restored = async |owner: Uuid| {
            let asked = std::cell::Cell::new(false);
            let who = async || {
                asked.set(true);
                Ok((owner, key.clone()))
            };
            restore(&registry, who, start).await.unwrap();
            (started.take().concat(), asked.get())
        };
        let nothing = || (Vec::new(), false);
        let shown = || {
            let status = remote_mcp_relay_status(Some(client));
            (status.remembered, status.selected_project_ids)
        };
        let by_hand = async || {
            let link = Link {
                client,
                generation: reserve(client, None).await.unwrap(),
                owner_generation: crate::native_owner_session_generation(),
            };
            begin(link, both.to_vec(), std::future::pending()).unwrap();
            link
        };
        assert_eq!(restored(owner).await, nothing());
        let link = by_hand().await;
        assert_eq!(shown(), (false, both.to_vec()));
        remember(link, owner, &key, &projects);
        assert_eq!(shown(), (true, both.to_vec()));
        assert_eq!(restored(owner).await, nothing());

        // The app starts again while one project is on a drive that is not connected yet.
        invalidate_owner_session();
        std::fs::remove_dir(&drive).unwrap();
        assert_eq!(remote_mcp_relay_status(Some(client)).state, "idle");
        assert_eq!(shown(), (true, both.to_vec()));
        assert!(remote_mcp_relay_status(None).remembered);
        assert_eq!(restored(owner).await, (vec!["eins".to_owned()], true));
        assert_eq!(remote_mcp_relay_status(Some(client)).state, "connecting");
        assert_eq!(restored(owner).await, nothing());
        std::fs::create_dir(&drive).unwrap();
        assert_eq!(restored(owner).await, (both.to_vec(), true));

        // A refusal is not tried again at once, unless something changed on this device.
        let refuse = || {
            let generation = relays().clients[&client].generation;
            publish(Link { generation, ..link }, "blocked", Some("REFUSED"));
        };
        refuse();
        assert_eq!(restored(owner).await, nothing());
        try_refused_again();
        assert_eq!(restored(owner).await, (both.to_vec(), true));
        refuse();
        relays().clients.get_mut(&client).unwrap().refused_at =
            Instant::now().checked_sub(REFUSED_FOR);
        assert_eq!(restored(owner).await, (both.to_vec(), true));

        // None of the projects is there, so there is nothing to connect for.
        invalidate_owner_session();
        std::fs::rename(&folder, folder.with_extension("weg")).unwrap();
        assert_eq!(restored(owner).await, nothing());
        std::fs::rename(folder.with_extension("weg"), &folder).unwrap();

        // It neither comes back for another owner nor after a decision of this one.
        let store = remembered_store().unwrap();
        assert_eq!(restored(Uuid::new_v4()).await, (Vec::new(), true));
        assert_eq!(shown(), (false, Vec::new()));
        let link = by_hand().await;
        remember(link, owner, &key, &projects);
        let kept = store.read(client).unwrap();
        remote_mcp_relay_stop(Some(client)).await;
        assert_eq!(shown(), (false, both.to_vec()));
        assert!(reserve(client, Some(&kept)).await.is_none());
        remember(link, owner, &key, &projects);
        assert_eq!(shown(), (false, both.to_vec()));
        for end in ["sign out", "end all"] {
            remember(by_hand().await, owner, &key, &projects);
            invalidate_owner_session();
            assert!(shown().0);
            match end {
                "sign out" => forget_remembered(),
                _ => drop(remote_mcp_relay_stop(None).await),
            }
            assert!(!shown().0, "{end}");
        }
        // A status without projects comes back as well.
        remember(by_hand().await, owner, &key, &[]);
        invalidate_owner_session();
        assert_eq!(restored(owner).await, (Vec::new(), true));
        assert_eq!(remote_mcp_relay_status(Some(client)).state, "connecting");
        remote_mcp_relay_stop(None).await;
        for folder in [folder, store.0] {
            std::fs::remove_dir_all(folder).unwrap();
        }
    }

    #[tokio::test]
    async fn each_client_keeps_its_own_connection_until_sign_out() {
        let _alone = ONE_AT_A_TIME.lock().await;
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/beta4_terminal_profile_wire.json"
        ))
        .unwrap();
        let ticket: Ticket = serde_json::from_value(fixture["ticket"].clone()).unwrap();
        let registry = serde_json::json!({"schemaVersion":1,"projects":[{"id":"katosync","rootPath":std::env::temp_dir(),"focus":{"status":"active"}}]});
        let projects = git_status::approve_projects(&registry, &["katosync".into()]).unwrap();
        let state = |client: Option<Uuid>| remote_mcp_relay_status(client).state;
        let connect = async |client: Uuid| {
            let link = Link {
                client,
                generation: reserve(client, None).await.unwrap(),
                owner_generation: crate::native_owner_session_generation(),
            };
            assert_eq!(state(Some(client)), "idle");
            relays().clients.get_mut(&client).unwrap().task =
                Some(tokio::spawn(std::future::pending::<()>()));
            let now = now_ms().unwrap();
            publish_ack(link, now, now + 30_000, &ticket, &projects).unwrap();
            assert_eq!(
                relays().clients[&client].terminal_scopes[0].oauth_client_id,
                client
            );
            assert_eq!(state(Some(client)), "connected");
            link
        };
        assert_eq!(state(None), "idle");
        let first = connect(Uuid::new_v4()).await;
        let second = connect(Uuid::new_v4()).await;
        assert_ne!(first.generation, second.generation);

        remote_mcp_relay_stop(Some(first.client)).await;
        // A late report of the ended connection must not revive it.
        publish(first, "connecting", None);
        assert_eq!(state(Some(first.client)), "idle");
        assert!(first.current().is_err());
        assert_eq!(state(Some(second.client)), "connected");
        assert!(second.current().is_ok());
        // Without a client the running connection stays visible and can be ended.
        assert_eq!(state(None), "connected");
        let first = connect(first.client).await;
        assert_eq!(remote_mcp_relay_stop(None).await.state, "idle");
        for link in [first, second] {
            assert_eq!(state(Some(link.client)), "idle");
            assert!(link.current().is_err());
        }

        let second = connect(second.client).await;
        // What a chat asked is shown in local time and stays visible over a restart.
        let key = SigningKey::from_bytes(&[6; 32]);
        let answered = |link, count: u64| {
            let live = Live {
                link,
                clock: Clock { offset: 120_000 },
                ticket: &ticket,
                projects: &projects,
                key: &key,
            };
            for at in 1..=count {
                // Waiting asks the same again and again, and that stays one entry.
                for ago in [500, 0] {
                    project_session::Host::answered(
                        &live,
                        project_session::Reading {
                            at: 1_800_000_000_000 + at - ago,
                            tool: git_status::TOOL,
                            project_id: "katosync".into(),
                            subject: at.to_string(),
                            error_code: None,
                        },
                    );
                }
            }
        };
        let shown = |client| {
            let readings = remote_mcp_relay_status(Some(client)).readings;
            (readings.first().map(|reading| reading.at), readings.len())
        };
        answered(second, 3);
        assert_eq!(shown(second.client), (Some(1_799_999_880_003), 3));
        answered(second, 35);
        let expected = (Some(1_799_999_880_035), 30);
        assert_eq!(shown(second.client), expected);
        assert_eq!(shown(first.client), (None, 0));
        remote_mcp_relay_stop(Some(second.client)).await;
        answered(second, 1);
        assert_eq!(shown(second.client), expected);
        let second = connect(second.client).await;
        assert_eq!(shown(second.client), expected);

        invalidate_owner_session();
        assert_eq!(state(None), "idle");
        assert!(second.current().is_err());
        assert_eq!(shown(connect(second.client).await.client), (None, 0));
        remote_mcp_relay_stop(None).await;
    }

    #[tokio::test]
    async fn approved_commands_last_until_the_owner_takes_them_back() {
        let _alone = ONE_AT_A_TIME.lock().await;
        let folder = std::env::temp_dir().join(format!("katosync-approve-{}", Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        let registry = serde_json::json!({"schemaVersion":1,"projects":[{"id":"katosync","rootPath":folder,"focus":{"status":"active"}}]});
        let project = git_status::approve_projects(&registry, &["katosync".into()]);
        let project = project.unwrap().remove(0);
        let (owner, key) = (Uuid::new_v4(), SigningKey::from_bytes(&[7; 32]));
        let [client, other] = [Uuid::new_v4(), Uuid::new_v4()];
        const LONG: &str = "git -c 'alias.los=!sleep 60' los";
        let change = |client, change| {
            let now = crate::native_owner_session_generation();
            let known = change_commands(owner, client, &key, now, &project, change)?;
            Ok::<_, String>(known.into_iter().map(|c| c.id).collect::<Vec<_>>())
        };
        let known = |client| change(client, CommandChange::None).unwrap();
        let approve = |client, line: &str| {
            let (line, folder) = (line.to_owned(), String::new());
            change(client, CommandChange::Approve { line, folder })
        };
        let connect = async |client| Link {
            client,
            generation: reserve(client, None).await.unwrap(),
            owner_generation: crate::native_owner_session_generation(),
        };
        // Starts it the way a question of a chat does, over a connection that still stands.
        let run = async |client, id: &str| {
            let (link, key) = (connect(client).await, key.clone());
            let chat = project_runs::Chat {
                runs: &RUNS,
                owner,
                client,
                approved: Box::new(move || approved_while(link, owner, &key)),
            };
            let input = serde_json::json!({"commandId":id,"waitSeconds":0});
            let call = project_contract::Call::read("katosync_run_command", input).unwrap();
            let budget = project_contract::Budget {
                until: Instant::now() + Duration::from_secs(5),
                stop: Default::default(),
            };
            let answer = project_tools::run(chat, project.clone(), call, budget).await;
            answer.map(|_| ()).map_err(|failure| failure.code())
        };
        let running = |client| remote_mcp_relay_status(client).running_commands.len();
        let ended = async |client| {
            for _ in 0..500 {
                if running(client) == 0 {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("still running");
        };

        assert!(known(client).is_empty());
        assert_eq!(approve(client, "git --version").unwrap(), ["git-version"]);
        let long = "git-c-alias-los-sleep-60-los";
        assert_eq!(approve(client, LONG).unwrap(), ["git-version", long]);
        assert_eq!(
            approve(client, LONG).unwrap_err(),
            "REMOTE_MCP_COMMAND_KNOWN"
        );
        assert!(known(other).is_empty());
        assert_eq!(run(other, long).await, Err("COMMAND_UNKNOWN"));
        // Neither another owner nor another device can use the list.
        assert!(approved_commands(Uuid::new_v4(), client, &key).is_empty());
        assert!(approved_commands(owner, client, &SigningKey::from_bytes(&[8; 32])).is_empty());

        // Without the approval its run ends as well.
        assert_eq!(run(client, long).await, Ok(()));
        assert_eq!([Some(client), None, Some(other)].map(running), [1, 1, 0]);
        let removed = change(client, CommandChange::Remove { id: long.into() });
        assert_eq!(removed.unwrap(), ["git-version"]);
        ended(None).await;
        assert_eq!(run(client, long).await, Err("COMMAND_UNKNOWN"));

        // Ending the connection ends the run, but the approval stays for the next one.
        for line in [LONG, "git status"] {
            approve(client, line).unwrap();
        }
        approve(other, LONG).unwrap();
        assert_eq!(run(client, long).await, Ok(()));
        remote_mcp_relay_stop(Some(other)).await;
        // Whatever was asked to end has ended by then.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(running(Some(client)), 1);
        remote_mcp_relay_stop(Some(client)).await;
        ended(Some(client)).await;
        assert_eq!(known(client), ["git-version", long, "git-status"]);
        let link = connect(client).await;
        assert_eq!(approved_while(link, owner, &key).len(), 3);
        remote_mcp_relay_stop(Some(client)).await;
        assert!(approved_while(link, owner, &key).is_empty());
        assert_eq!(run(client, long).await, Ok(()));
        let id = remote_mcp_relay_status(Some(client)).running_commands[0].run_id;
        remote_mcp_relay_stop_command(id);
        ended(Some(client)).await;

        // A revoked client starts from nothing, the other one keeps its commands.
        assert_eq!(run(client, long).await, Ok(()));
        client_revoked(client).await;
        ended(Some(client)).await;
        assert!(known(client).is_empty());
        assert_eq!(known(other), [long]);

        // After the sign-out nothing is left, and nothing is added for the last owner.
        assert_eq!(run(other, long).await, Ok(()));
        invalidate_owner_session();
        forget_remembered();
        ended(None).await;
        assert!(known(other).is_empty());
        let past = crate::native_owner_session_generation().wrapping_sub(1);
        let late = change_commands(owner, client, &key, past, &project, CommandChange::None);
        assert_eq!(late.unwrap_err(), "REMOTE_MCP_OWNER_CHANGED");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn relay_pin_is_independent_and_valid() {
        let (kid, key) = server_key().unwrap();
        assert_eq!(kid, "katosync_beta4_relay_20261118c");
        assert_eq!(
            URL_SAFE_NO_PAD.encode(key.as_bytes()),
            "acB-nHkhkUfObDvJkOCBKIOkw-Zn3D-d3hnCusxeMKk"
        );
    }
    #[test]
    fn relay_retries_network_but_not_consent_identity_or_signatures() {
        assert!(transient("REMOTE_MCP_RELAY_TIMEOUT"));
        for code in [
            "REMOTE_MCP_RELAY_CONSENT_REQUIRED",
            "REMOTE_MCP_OWNER_CHANGED",
            "REMOTE_MCP_RELAY_TICKET_INVALID",
            "RC72_SIGNED_SERVER_PROOF_NOT_VERIFIED",
        ] {
            assert!(!transient(code));
        }
    }

    #[test]
    fn terminal_ticket_requires_explicit_local_opt_in_and_selected_project() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/beta4_terminal_profile_wire.json"
        ))
        .unwrap();
        let ticket: Ticket = serde_json::from_value(fixture["ticket"].clone()).unwrap();
        let key = SigningKey::from_bytes(&[fixture["deviceSeedByte"].as_u64().unwrap() as u8; 32]);
        let now = fixture["nowMs"].as_u64().unwrap();
        let registry = serde_json::json!({"schemaVersion":1,"projects":[{"id":"katosync","rootPath":std::env::temp_dir(),"focus":{"status":"active"}}]});
        let projects = git_status::approve_projects(&registry, &["katosync".into()]).unwrap();
        assert!(valid_ticket_with_profiles(
            &ticket,
            ticket.oauth_client_id.unwrap(),
            ticket.owner_id,
            ticket.device_id,
            &key,
            now,
            &projects,
            true
        )
        .is_ok());
        assert!(valid_ticket_with_profiles(
            &ticket,
            ticket.oauth_client_id.unwrap(),
            ticket.owner_id,
            ticket.device_id,
            &key,
            now,
            &projects,
            false
        )
        .is_err());
        assert!(valid_ticket_with_profiles(
            &ticket,
            ticket.oauth_client_id.unwrap(),
            ticket.owner_id,
            ticket.device_id,
            &key,
            now,
            &[],
            true
        )
        .is_err());
    }

    #[test]
    fn websocket_owner_bearer_is_bound_to_fixed_origin_and_sensitive_headers() {
        let fixture = connector_fixture();
        let mut ticket: Ticket = serde_json::from_value(fixture["ticket"].clone()).unwrap();
        let client = ticket.oauth_client_id.unwrap();
        let owner = ticket.owner_id;
        let device = ticket.device_id;
        let claims = serde_json::json!({
            "iss":format!("{}/auth/v1",crate::KATOSYNC_AUTH_URL),
            "sub":owner,"session_id":Uuid::new_v4(),
            "aud":"authenticated","role":"authenticated","exp":now_ms().unwrap()/1000+90,
        });
        // Synthetic token: only native consistency is tested here; the Worker
        // independently verifies the real provider signature before DO lookup.
        let encode = |claims: &serde_json::Value| {
            format!(
                "e30.{}.synthetic-signature",
                URL_SAFE_NO_PAD.encode(claims.to_string())
            )
        };
        let token = encode(&claims);
        let request = websocket_request(&ticket, client, owner, device, &token).unwrap();
        assert_eq!(request.uri().scheme_str(), Some("wss"));
        assert_eq!(request.uri().host(), Some("remote-mcp.katoos.de"));
        assert_eq!(request.uri().path(), "/api/device-relay/socket");
        assert!(request.uri().query().is_none());
        let bearer =
            &request.headers()[tokio_tungstenite::tungstenite::http::header::AUTHORIZATION];
        assert_eq!(bearer.to_str().unwrap(), format!("Bearer {token}"));
        assert!(bearer.is_sensitive());
        assert!(request.headers()["X-KatoSync-Relay-Ticket"].is_sensitive());
        assert_eq!(
            request.headers()["X-KatoSync-Relay-Device"]
                .to_str()
                .unwrap(),
            device.to_string()
        );
        assert_eq!(
            request.headers()[TARGET_CLIENT_HEADER].to_str().unwrap(),
            client.to_string()
        );
        let diagnostic = format!("{request:?}");
        assert!(!diagnostic.contains(&token));
        assert!(!diagnostic.contains(&ticket.ticket));
        for (key, value) in [
            ("sub", serde_json::json!(Uuid::new_v4())),
            ("exp", serde_json::json!(1)),
            ("oauth_client_id", serde_json::json!(Uuid::new_v4())),
        ] {
            let mut changed = claims.clone();
            changed[key] = value;
            let token = encode(&changed);
            assert!(websocket_request(&ticket, client, owner, device, &token).is_err());
        }
        let other = Uuid::new_v4();
        assert!(websocket_request(&ticket, other, owner, device, &token).is_err());
        assert!(websocket_request(&ticket, client, other, device, &token).is_err());
        assert!(websocket_request(&ticket, client, owner, other, &token).is_err());
        ticket.route = "wss://untrusted.invalid/collect".into();
        assert!(websocket_request(&ticket, client, owner, device, &token).is_err());
    }
}
