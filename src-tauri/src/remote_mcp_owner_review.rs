// Created by NMKato Solutions
//! Native-only KatoOS actor -> separately reviewed MCP client consent.
//! Tokens, intent nonces and GoTrue challenges never cross the IPC boundary.
//! This bridge cannot approve device access or execute a remote job.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use uuid::Uuid;
use zeroize::Zeroizing;

const ORIGIN: &str = "https://remote-mcp.katoos.de";
const OWNER_PATH: &str = "/api/owner/remote-mcp";
/// Names the client this app manages. Without it the service answers for its first one.
pub(crate) const TARGET_CLIENT_HEADER: &str = "X-KatoSync-Target-Client";
const CLIENTS_PATH: &str = "/api/owner/remote-mcp/clients";
const MAX_RESPONSE: usize = 65_536;
const SCOPES: [&str; 6] = [
    "devices.list",
    "device.status",
    "git.status",
    "project.read",
    "project.run",
    "project.write",
];
const WITH_TERMINAL: [&str; 4] = [
    "devices.list",
    "device.status",
    "git.status",
    "terminal.run_profile",
];
/// A renewal lasts 29 days from the moment the service prepared it.
const RENEWAL_DAYS: i64 = 29;
const DAY_MS: i64 = 24 * 3_600_000;

/// How far an approval goes. Every level includes the ones before it.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClientLevel {
    Status,
    Git,
    Read,
    Run,
    Write,
}
const LEVELS: [ClientLevel; 5] = [
    ClientLevel::Status,
    ClientLevel::Git,
    ClientLevel::Read,
    ClientLevel::Run,
    ClientLevel::Write,
];
impl ClientLevel {
    fn scopes(self) -> &'static [&'static str] {
        &SCOPES[..self as usize + 2]
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetClient {
    pub(crate) id: Uuid,
    pub(crate) name: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientGrant {
    pub(crate) id: Uuid,
    pub(crate) status: String,
    pub(crate) expires_at: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpFactor {
    pub(crate) id: Uuid,
    friendly_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerSnapshot {
    protocol: &'static str,
    pub(crate) target_client: TargetClient,
    pub(crate) client_grant: Option<ClientGrant>,
    pub(crate) allowed_tools: Vec<String>,
    can_request_client: bool,
    can_approve: bool,
    can_revoke: bool,
    can_renew: bool,
    offered_levels: Vec<ClientLevel>,
    requires_mfa: bool,
    approval_state: String,
    revision: Option<String>,
    pub(crate) factors: Vec<TotpFactor>,
    device_access_enabled: bool,
    remote_execution_allowed: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ListedGrant {
    status: String,
    expires_at: String,
}

/// A client the service knows for this owner. Being listed is not a permission.
#[derive(Deserialize, Serialize)]
struct ListedClient {
    id: Uuid,
    name: Option<String>,
    available: bool,
    grant: Option<ListedGrant>,
}

#[derive(Serialize)]
pub struct ClientList {
    protocol: &'static str,
    clients: Vec<ListedClient>,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DecisionAction {
    ApproveClient,
    RevokeClient,
    RenewClient,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedReview {
    protocol: &'static str,
    review_id: Uuid,
    action: DecisionAction,
    target_client: TargetClient,
    allowed_tools: Vec<String>,
    expires_at: i64,
    /// Until when a renewed approval would last.
    grant_expires_at: Option<i64>,
}

#[derive(Deserialize)]
struct WireGrant {
    grant_id: Uuid,
    status: String,
    allowed_tools: Vec<String>,
    expires_at: String,
    revoked_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireFactor {
    id: Uuid,
    friendly_name: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSnapshot {
    version: u8,
    source: String,
    owner_verified: bool,
    target_client: TargetClient,
    client_grant: Option<WireGrant>,
    allowed_tools: Vec<String>,
    can_request_client: bool,
    can_approve: bool,
    #[serde(default)]
    can_revoke: bool,
    #[serde(default)]
    can_renew: bool,
    #[serde(default)]
    offered_levels: Option<Vec<Value>>,
    requires_mfa: bool,
    approval_state: String,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    factors: Vec<WireFactor>,
    device_access_enabled: bool,
    remote_execution_allowed: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireClients {
    version: u8,
    source: String,
    clients: Vec<ListedClient>,
    device_access_enabled: bool,
    remote_execution_allowed: bool,
}

pub(crate) struct OwnerContext {
    pub(crate) generation: u64,
    pub(crate) uid: String,
    /// Every request of this review is about this client. None is the service's first one.
    pub(crate) target_client: Option<Uuid>,
}

struct PendingReview {
    id: Uuid,
    context: OwnerContext,
    action: DecisionAction,
    grant_id: Uuid,
    target_client_id: Uuid,
    intent_id: Uuid,
    nonce: Zeroizing<String>,
    factor_id: Uuid,
    auth_challenge_id: Uuid,
    expires_at: i64,
    allowed_tools: Vec<String>,
    grant_expires_at: Option<i64>,
}

#[derive(Default)]
struct ReviewState {
    operation: u64,
    pending: Option<PendingReview>,
}

static REVIEW: OnceLock<Mutex<ReviewState>> = OnceLock::new();
fn review_state() -> &'static Mutex<ReviewState> {
    REVIEW.get_or_init(|| Mutex::new(ReviewState::default()))
}

fn invalid() -> String {
    "REMOTE_MCP_OWNER_INVALID_RESPONSE".into()
}

pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn exactly(tools: &[String], expected: &[&str]) -> bool {
    tools.len() == expected.len()
        && expected
            .iter()
            .all(|scope| tools.iter().any(|tool| tool == scope))
}

/// One of the levels, or Git together with the terminal profile. Nothing else can be approved.
pub(crate) fn known_scopes(tools: &[String]) -> bool {
    LEVELS.iter().any(|level| exactly(tools, level.scopes())) || exactly(tools, &WITH_TERMINAL)
}

pub(crate) fn same_tools(left: &[String], right: &[String]) -> bool {
    known_scopes(left)
        && known_scopes(right)
        && left.len() == right.len()
        && left.iter().all(|tool| right.contains(tool))
}

/// The levels the service offers now, lowest first. Names this app does not know are left out.
fn offered_levels(named: Option<Vec<Value>>) -> Result<Vec<ClientLevel>, String> {
    let Some(named) = named else {
        // A service without levels knows the first two.
        return Ok(vec![ClientLevel::Status, ClientLevel::Git]);
    };
    let known: Vec<ClientLevel> = named
        .into_iter()
        .filter_map(|name| serde_json::from_value(name).ok())
        .collect();
    if known.is_empty() || !LEVELS.starts_with(&known) {
        return Err(invalid());
    }
    Ok(known)
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 80
}

pub(crate) fn valid_target(target: &TargetClient) -> bool {
    !target.id.is_nil() && valid_name(&target.name)
}

pub(crate) fn valid_revision(revision: &str) -> bool {
    revision.len() == 64
        && revision
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn parse_time(value: &str) -> Result<i64, String> {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|time| time.timestamp_millis())
        .map_err(|_| invalid())
}

fn sanitize_snapshot(value: Value) -> Result<OwnerSnapshot, String> {
    let wire: WireSnapshot = serde_json::from_value(value).map_err(|_| invalid())?;
    if wire.version != 1
        || wire.source != "katosync-owner-review"
        || !wire.owner_verified
        || !valid_target(&wire.target_client)
        || !known_scopes(&wire.allowed_tools)
        || !wire.requires_mfa
        || wire.device_access_enabled
        || wire.remote_execution_allowed
        || wire.factors.len() > 10
        || wire.revision.as_ref().is_some_and(|x| !valid_revision(x))
        || !matches!(
            wire.approval_state.as_str(),
            "actor_target_mfa_bridge_required"
                | "owner_approval_not_configured"
                | "owner_approval_unavailable"
                | "request_required"
                | "totp_enrollment_required"
                | "review_required"
                | "approved"
                | "revoked"
        )
    {
        return Err(invalid());
    }
    let mut factors = Vec::new();
    for factor in wire.factors {
        if factor.id.is_nil()
            || factor.kind != "totp"
            || factor.friendly_name.chars().count() > 80
            || factors.iter().any(|item: &TotpFactor| item.id == factor.id)
        {
            return Err(invalid());
        }
        factors.push(TotpFactor {
            id: factor.id,
            friendly_name: factor.friendly_name,
        });
    }
    let client_grant = match wire.client_grant {
        Some(grant) => {
            if grant.grant_id.is_nil()
                || !matches!(grant.status.as_str(), "pending" | "approved")
                || grant.revoked_at.is_some()
                || !same_tools(&grant.allowed_tools, &wire.allowed_tools)
            {
                return Err(invalid());
            }
            parse_time(&grant.expires_at)?;
            Some(ClientGrant {
                id: grant.grant_id,
                status: grant.status,
                expires_at: grant.expires_at,
            })
        }
        None => None,
    };
    let grant_status = client_grant.as_ref().map(|grant| grant.status.as_str());
    if (wire.can_request_client && client_grant.is_some())
        || (wire.can_approve
            && (grant_status != Some("pending") || factors.is_empty() || wire.revision.is_none()))
        || ((wire.can_revoke || wire.can_renew)
            && (grant_status != Some("approved") || factors.is_empty() || wire.revision.is_none()))
    {
        return Err(invalid());
    }
    if wire.can_approve
        && parse_time(&client_grant.as_ref().ok_or_else(invalid)?.expires_at)? <= now_ms()
    {
        return Err("REMOTE_MCP_OWNER_REVIEW_EXPIRED".into());
    }
    Ok(OwnerSnapshot {
        protocol: "katosync-remote-mcp-owner-v1",
        target_client: wire.target_client,
        client_grant,
        allowed_tools: wire.allowed_tools,
        can_request_client: wire.can_request_client,
        can_approve: wire.can_approve,
        can_revoke: wire.can_revoke,
        can_renew: wire.can_renew,
        offered_levels: offered_levels(wire.offered_levels)?,
        requires_mfa: true,
        approval_state: wire.approval_state,
        revision: wire.revision,
        factors,
        device_access_enabled: false,
        remote_execution_allowed: false,
    })
}

fn sanitize_clients(value: Value) -> Result<ClientList, String> {
    let wire: WireClients = serde_json::from_value(value).map_err(|_| invalid())?;
    let ids: std::collections::HashSet<_> = wire.clients.iter().map(|client| client.id).collect();
    if wire.version != 1
        || wire.source != "katosync-owner-clients"
        || wire.device_access_enabled
        || wire.remote_execution_allowed
        || !(1..=10).contains(&wire.clients.len())
        || ids.len() != wire.clients.len()
        || ids.contains(&Uuid::nil())
        || wire.clients.iter().any(|client| match &client.name {
            Some(name) => !client.available || !valid_name(name),
            None => client.available || client.grant.is_some(),
        })
        || wire
            .clients
            .iter()
            .filter_map(|client| client.grant.as_ref())
            .any(|grant| {
                !matches!(grant.status.as_str(), "pending" | "approved")
                    || parse_time(&grant.expires_at).is_err()
            })
    {
        return Err(invalid());
    }
    Ok(ClientList {
        protocol: "katosync-remote-mcp-clients-v1",
        clients: wire.clients,
    })
}

pub(crate) fn check_generation(context: &OwnerContext) -> Result<(), String> {
    if context.generation != crate::native_owner_session_generation() {
        return Err("REMOTE_MCP_OWNER_SESSION_CHANGED".into());
    }
    Ok(())
}

pub(crate) async fn context(target_client: Option<Uuid>) -> Result<OwnerContext, String> {
    if !cfg!(feature = "katoos-auth-qa") {
        return Err("REMOTE_MCP_OWNER_NOT_CONFIGURED".into());
    }
    let generation = crate::native_owner_session_generation();
    let uid = crate::github_app_auth::verified_katosync_user()
        .await
        .map_err(|_| "REMOTE_MCP_OWNER_LOGIN_REQUIRED".to_string())?;
    let context = OwnerContext {
        generation,
        uid,
        target_client,
    };
    check_generation(&context)?;
    Ok(context)
}

pub(crate) async fn recheck(context: &OwnerContext) -> Result<(), String> {
    check_generation(context)?;
    crate::mesh_identity::same_account_still_verified(&context.uid)
        .await
        .map_err(|_| "REMOTE_MCP_OWNER_SESSION_CHANGED".to_string())?;
    check_generation(context)
}

/// Names the client a request is about. Without one the service means its first client.
pub(crate) fn for_client(
    request: reqwest::RequestBuilder,
    client: Option<Uuid>,
) -> reqwest::RequestBuilder {
    match client {
        Some(client) => request.header(TARGET_CLIENT_HEADER, client.to_string()),
        None => request,
    }
}
pub(crate) async fn request(
    context: &OwnerContext,
    path: &'static str,
    body: Option<Value>,
) -> Result<Value, String> {
    recheck(context).await?;
    let token = Zeroizing::new(
        crate::ensure_supabase_access_token()
            .await
            .map_err(|_| "REMOTE_MCP_OWNER_LOGIN_REQUIRED".to_string())?,
    );
    check_generation(context)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| "REMOTE_MCP_OWNER_UNAVAILABLE".to_string())?;
    let url = format!("{ORIGIN}{path}");
    let builder = if let Some(body) = body {
        client.post(url).json(&body)
    } else {
        client.get(url)
    };
    // A final auth-generation check is adjacent to the outbound operation.
    check_generation(context)?;
    let mut response = for_client(builder, context.target_client)
        .bearer_auth(token.as_str())
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|_| "REMOTE_MCP_OWNER_UNAVAILABLE".to_string())?;
    if !response.status().is_success() {
        return Err(match response.status().as_u16() {
            401 => "REMOTE_MCP_OWNER_LOGIN_REQUIRED",
            429 => "REMOTE_MCP_OWNER_RATE_LIMITED",
            400 | 409 => "REMOTE_MCP_OWNER_REVIEW_CHANGED",
            _ => "REMOTE_MCP_OWNER_UNAVAILABLE",
        }
        .into());
    }
    if response
        .content_length()
        .is_some_and(|size| size > MAX_RESPONSE as u64)
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "REMOTE_MCP_OWNER_UNAVAILABLE".to_string())?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE {
            return Err(invalid());
        }
        bytes.extend_from_slice(&chunk);
    }
    recheck(context).await?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

pub(crate) async fn snapshot_for(context: &OwnerContext) -> Result<OwnerSnapshot, String> {
    let snapshot = sanitize_snapshot(request(context, OWNER_PATH, None).await?)?;
    check_target(context, &snapshot)?;
    check_generation(context)?;
    Ok(snapshot)
}

/// A service without client selection ignores the header and answers for its first client.
fn check_target(context: &OwnerContext, snapshot: &OwnerSnapshot) -> Result<(), String> {
    if context
        .target_client
        .is_some_and(|id| id != snapshot.target_client.id)
    {
        return Err(invalid());
    }
    Ok(())
}

pub async fn remote_mcp_owner_clients() -> Result<ClientList, String> {
    let context = context(None).await?;
    let clients = sanitize_clients(request(&context, CLIENTS_PATH, None).await?)?;
    check_generation(&context)?;
    Ok(clients)
}

pub async fn remote_mcp_owner_snapshot(client: Option<Uuid>) -> Result<OwnerSnapshot, String> {
    let context = context(client).await?;
    snapshot_for(&context).await
}

/// A service without levels understands the first two in their older form.
fn request_body(level: ClientLevel, terminal_profiles: bool) -> Value {
    match level {
        ClientLevel::Status => json!({}),
        ClientLevel::Git if terminal_profiles => {
            json!({"includeGitStatus":true,"includeTerminalProfiles":true})
        }
        ClientLevel::Git => json!({"includeGitStatus":true}),
        _ => json!({ "level": level }),
    }
}

pub async fn remote_mcp_owner_request_client(
    client: Uuid,
    level: ClientLevel,
    include_terminal_profiles: bool,
) -> Result<OwnerSnapshot, String> {
    if include_terminal_profiles && level != ClientLevel::Git {
        return Err("REMOTE_MCP_TERMINAL_GIT_SCOPE_REQUIRED".into());
    }
    let context = context(Some(client)).await?;
    let before = snapshot_for(&context).await?;
    if !before.can_request_client
        || before.client_grant.is_some()
        || !before.offered_levels.contains(&level)
    {
        return Err("REMOTE_MCP_OWNER_REVIEW_CHANGED".into());
    }
    let body = request_body(level, include_terminal_profiles);
    let result = request(&context, "/api/owner/remote-mcp/requests", Some(body)).await?;
    if !result.get("requestCreated").is_some_and(Value::is_boolean)
        || !matches!(
            result.get("status").and_then(Value::as_str),
            Some("pending_review" | "request_exists")
        )
        || result.get("deviceAccessEnabled") != Some(&Value::Bool(false))
        || result.get("remoteExecutionAllowed") != Some(&Value::Bool(false))
    {
        return Err(invalid());
    }
    snapshot_for(&context).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireIntent {
    version: u8,
    intent_id: Uuid,
    nonce: String,
    expires_at: String,
    action: DecisionAction,
    grant_id: Uuid,
    expected_revision: String,
    target_client: TargetClient,
    allowed_tools: Vec<String>,
    #[serde(default)]
    grant_expires_at: Option<String>,
    device_access_enabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireChallenge {
    version: u8,
    intent_id: Uuid,
    factor_id: Uuid,
    auth_challenge_id: Uuid,
    expires_at: String,
}

fn validate_intent(
    intent: &WireIntent,
    action: DecisionAction,
    grant_id: Uuid,
    revision: &str,
    client_id: Uuid,
    now: i64,
) -> Result<i64, String> {
    let expires = parse_time(&intent.expires_at)?;
    if intent.version != 1
        || intent.intent_id.is_nil()
        || intent.action != action
        || intent.grant_id != grant_id
        || intent.expected_revision != revision
        || intent.target_client.id != client_id
        || !valid_target(&intent.target_client)
        || !known_scopes(&intent.allowed_tools)
        || intent.device_access_enabled
        || intent.nonce.len() != 43
        || !intent
            .nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || expires <= now
        || expires > now + 5 * 60_000
    {
        return Err(invalid());
    }
    Ok(expires)
}

/// The new end of an approval. Only a renewal has one, and only the agreed one.
fn renewed_until(intent: &WireIntent, now: i64) -> Result<Option<i64>, String> {
    let until = intent
        .grant_expires_at
        .as_deref()
        .map(parse_time)
        .transpose()?;
    let agreed = match until {
        Some(until) => ((RENEWAL_DAYS - 1) * DAY_MS..=(RENEWAL_DAYS + 1) * DAY_MS)
            .contains(&until.saturating_sub(now)),
        None => true,
    };
    if !agreed || until.is_some() != (intent.action == DecisionAction::RenewClient) {
        return Err(invalid());
    }
    Ok(until)
}

/// Approving and revoking keep the level of the grant. A renewal names the one it asks for.
pub async fn remote_mcp_owner_prepare_decision(
    client: Uuid,
    action: DecisionAction,
    grant_id: String,
    expected_revision: String,
    factor_id: String,
    level: Option<ClientLevel>,
) -> Result<PreparedReview, String> {
    if level.is_some() != (action == DecisionAction::RenewClient) {
        return Err(invalid());
    }
    let context = context(Some(client)).await?;
    let grant_id = Uuid::parse_str(&grant_id).map_err(|_| invalid())?;
    let factor_id = Uuid::parse_str(&factor_id).map_err(|_| invalid())?;
    if !valid_revision(&expected_revision) {
        return Err(invalid());
    }
    let operation = {
        let mut state = review_state().lock().map_err(|_| invalid())?;
        state.operation = state.operation.checked_add(1).ok_or_else(invalid)?;
        state.pending = None;
        state.operation
    };
    let before = snapshot_for(&context).await?;
    let permitted = match action {
        DecisionAction::ApproveClient => before.can_approve,
        DecisionAction::RevokeClient => before.can_revoke,
        DecisionAction::RenewClient => {
            before.can_renew && level.is_some_and(|level| before.offered_levels.contains(&level))
        }
    };
    if !permitted
        || before.client_grant.as_ref().map(|grant| grant.id) != Some(grant_id)
        || before.revision.as_deref() != Some(expected_revision.as_str())
        || !before.factors.iter().any(|factor| factor.id == factor_id)
    {
        return Err("REMOTE_MCP_OWNER_REVIEW_CHANGED".into());
    }
    let mut body = json!({
        "version": 1, "action": action, "grantId": grant_id, "expectedRevision": expected_revision, "deviceId": null
    });
    let tools = match level {
        Some(level) => {
            body["level"] = json!(level);
            level.scopes().iter().map(|scope| (*scope).into()).collect()
        }
        None => before.allowed_tools,
    };
    let intent: WireIntent = serde_json::from_value(
        request(&context, "/api/owner/remote-mcp/intents", Some(body)).await?,
    )
    .map_err(|_| invalid())?;
    let expires_at = validate_intent(
        &intent,
        action,
        grant_id,
        &expected_revision,
        before.target_client.id,
        now_ms(),
    )?;
    let grant_expires_at = renewed_until(&intent, now_ms())?;
    if !same_tools(&intent.allowed_tools, &tools) {
        return Err("REMOTE_MCP_OWNER_REVIEW_CHANGED".into());
    }
    let nonce = Zeroizing::new(intent.nonce);
    let challenge: WireChallenge = serde_json::from_value(
        request(
            &context,
            "/api/owner/remote-mcp/intents/challenge",
            Some(json!({
                "intentId": intent.intent_id, "nonce": nonce.as_str(), "factorId": factor_id
            })),
        )
        .await?,
    )
    .map_err(|_| invalid())?;
    let challenge_expiry = parse_time(&challenge.expires_at)?;
    if challenge.version != 1
        || challenge.intent_id != intent.intent_id
        || challenge.factor_id != factor_id
        || challenge.auth_challenge_id.is_nil()
        || challenge_expiry > expires_at
        || challenge_expiry <= now_ms()
    {
        return Err(invalid());
    }
    recheck(&context).await?;
    let id = Uuid::new_v4();
    let receipt = PreparedReview {
        protocol: "katosync-remote-mcp-review-v1",
        review_id: id,
        action,
        target_client: intent.target_client.clone(),
        allowed_tools: intent.allowed_tools.clone(),
        expires_at: challenge_expiry,
        grant_expires_at,
    };
    let mut state = review_state().lock().map_err(|_| invalid())?;
    if operation != state.operation {
        return Err("REMOTE_MCP_OWNER_CANCELLED".into());
    }
    check_generation(&context)?;
    state.pending = Some(PendingReview {
        id,
        context,
        action,
        grant_id,
        target_client_id: intent.target_client.id,
        intent_id: intent.intent_id,
        nonce,
        factor_id,
        auth_challenge_id: challenge.auth_challenge_id,
        expires_at: challenge_expiry,
        allowed_tools: intent.allowed_tools,
        grant_expires_at,
    });
    Ok(receipt)
}

pub fn remote_mcp_owner_cancel_review(review_id: String) -> Result<(), String> {
    let id = Uuid::parse_str(&review_id).map_err(|_| invalid())?;
    let mut state = review_state().lock().map_err(|_| invalid())?;
    if state.pending.as_ref().is_some_and(|review| review.id == id) {
        state.pending = None;
        state.operation = state.operation.checked_add(1).ok_or_else(invalid)?;
    }
    drop(state);
    crate::remote_mcp_device_review::cancel_review(id)?;
    crate::remote_mcp_terminal::cancel_review(id)
}

/// The service must now show exactly what was confirmed.
fn decided(pending: &PendingReview, snapshot: &OwnerSnapshot) -> bool {
    let approved = snapshot
        .client_grant
        .as_ref()
        .filter(|grant| grant.id == pending.grant_id && grant.status == "approved");
    snapshot.target_client.id == pending.target_client_id
        && match (pending.action, approved) {
            (DecisionAction::RevokeClient, grant) => grant.is_none(),
            (_, None) => false,
            (_, Some(grant)) => {
                same_tools(&snapshot.allowed_tools, &pending.allowed_tools)
                    && pending
                        .grant_expires_at
                        .is_none_or(|until| parse_time(&grant.expires_at) == Ok(until))
            }
        }
}

pub async fn remote_mcp_owner_confirm_decision(
    review_id: String,
    code: String,
) -> Result<OwnerSnapshot, String> {
    let code = Zeroizing::new(code);
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err("REMOTE_MCP_OWNER_MFA_INVALID_CODE".into());
    }
    let id = Uuid::parse_str(&review_id).map_err(|_| invalid())?;
    let pending = {
        let mut state = review_state().lock().map_err(|_| invalid())?;
        if !state.pending.as_ref().is_some_and(|review| review.id == id) {
            return Err("REMOTE_MCP_OWNER_REVIEW_EXPIRED".into());
        }
        // Every attempt consumes the local review exactly once, including failed codes.
        state.pending.take().ok_or_else(invalid)?
    };
    if pending.expires_at <= now_ms() {
        return Err("REMOTE_MCP_OWNER_REVIEW_EXPIRED".into());
    }
    recheck(&pending.context).await?;
    crate::verify_remote_mcp_totp_native(
        &pending.factor_id.to_string(),
        &pending.auth_challenge_id.to_string(),
        code.as_str(),
    )
    .await?;
    // Native MFA verification persisted rotated credentials. The next request
    // fetches that current AAL2 bearer; no credential is returned to JavaScript.
    recheck(&pending.context).await?;
    if pending.expires_at <= now_ms() {
        return Err("REMOTE_MCP_OWNER_REVIEW_EXPIRED".into());
    }
    let result = request(
        &pending.context,
        "/api/owner/remote-mcp/decisions",
        Some(json!({
            "intentId": pending.intent_id, "nonce": pending.nonce.as_str(),
            "factorId": pending.factor_id, "authChallengeId": pending.auth_challenge_id
        })),
    )
    .await?;
    let expected = match pending.action {
        DecisionAction::ApproveClient | DecisionAction::RenewClient => "approved",
        DecisionAction::RevokeClient => "revoked",
    };
    if result.get("version").and_then(Value::as_u64) != Some(1)
        || result.get("status").and_then(Value::as_str) != Some(expected)
        || result.get("clientGrantChanged") != Some(&Value::Bool(true))
        || result.get("deviceAccessEnabled") != Some(&Value::Bool(false))
        || result.get("remoteExecutionAllowed") != Some(&Value::Bool(false))
        || result
            .get("auditId")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .is_none()
    {
        return Err(invalid());
    }
    let snapshot = snapshot_for(&pending.context).await?;
    if !decided(&pending, &snapshot) {
        return Err("REMOTE_MCP_OWNER_REVIEW_CHANGED".into());
    }
    check_generation(&pending.context)?;
    if pending.action == DecisionAction::RevokeClient {
        crate::remote_mcp_relay::remote_mcp_relay_stop(Some(pending.target_client_id)).await;
    } else {
        crate::remote_mcp_relay::try_refused_again();
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire() -> Value {
        json!({"version":1,"source":"katosync-owner-review","ownerVerified":true,
            "targetClient":{"id":"11111111-1111-4111-8111-111111111111","name":"ChatGPT KatoSync"},
            "clientGrant":null,"allowedTools":["devices.list","device.status"],
            "canRequestClient":true,"canApprove":false,"requiresMfa":true,
            "approvalState":"owner_approval_not_configured","deviceAccessEnabled":false,"remoteExecutionAllowed":false})
    }

    #[test]
    fn pending_only_snapshot_never_invents_mfa_or_device_permission() {
        let parsed = sanitize_snapshot(wire()).unwrap();
        assert!(parsed.can_request_client);
        assert!(!parsed.can_approve);
        assert!(!parsed.can_revoke);
        assert!(!parsed.can_renew);
        assert!(parsed.revision.is_none());
        assert!(parsed.factors.is_empty());
        assert!(!parsed.device_access_enabled);
        assert!(!parsed.remote_execution_allowed);
    }

    #[test]
    fn owner_target_readonly_scope_and_mfa_are_mandatory() {
        for (key, value) in [
            ("ownerVerified", json!(false)),
            ("requiresMfa", json!(false)),
            ("deviceAccessEnabled", json!(true)),
            ("remoteExecutionAllowed", json!(true)),
            ("allowedTools", json!(["devices.list", "remote.exec"])),
            ("canApprove", json!(true)),
            ("canRevoke", json!(true)),
            ("canRenew", json!(true)),
        ] {
            let mut invalid = wire();
            invalid[key] = value;
            assert!(sanitize_snapshot(invalid).is_err(), "{key}");
        }
    }

    #[test]
    fn optional_git_scope_must_match_exact_current_grant() {
        let mut input = wire();
        input["allowedTools"] = json!(["devices.list", "device.status", "git.status"]);
        assert_eq!(
            sanitize_snapshot(input.clone())
                .unwrap()
                .allowed_tools
                .len(),
            3
        );
        input["canRequestClient"] = json!(false);
        input["clientGrant"] = json!({"grant_id":Uuid::new_v4(),"status":"pending","allowed_tools":["devices.list","device.status"],"expires_at":"2027-01-01T00:00:00Z","revoked_at":null});
        assert!(sanitize_snapshot(input.clone()).is_err());
        input["clientGrant"]["allowed_tools"] =
            json!(["devices.list", "device.status", "git.status"]);
        assert!(sanitize_snapshot(input).is_ok());
    }

    fn tools(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn only_the_levels_and_the_terminal_profile_can_be_approved() {
        for level in LEVELS {
            assert!(known_scopes(&tools(level.scopes())), "{level:?}");
        }
        assert!(known_scopes(&tools(&WITH_TERMINAL)));
        assert_eq!(ClientLevel::Status.scopes(), &SCOPES[..2]);
        assert_eq!(ClientLevel::Read.scopes().last(), Some(&"project.read"));
        assert_eq!(ClientLevel::Write.scopes(), &SCOPES[..]);
        for refused in [
            &["devices.list"][..],
            &["devices.list", "git.status"],
            &["devices.list", "device.status", "terminal.exec"],
            &["devices.list", "device.status", "project.read"],
            &["devices.list", "device.status", "terminal.run_profile"],
            &["devices.list", "device.status", "git.status", "git.status"],
            &[
                "devices.list",
                "device.status",
                "git.status",
                "project.write",
            ],
            &[
                "devices.list",
                "device.status",
                "git.status",
                "project.read",
                "terminal.run_profile",
            ],
        ] {
            assert!(!known_scopes(&tools(refused)), "{refused:?}");
        }
    }

    #[test]
    fn offered_levels_start_with_the_lowest_and_leave_out_unknown_names() {
        let offered = |named: Value| {
            let mut input = wire();
            input["offeredLevels"] = named;
            sanitize_snapshot(input).map(|snapshot| snapshot.offered_levels)
        };
        assert_eq!(
            sanitize_snapshot(wire()).unwrap().offered_levels,
            LEVELS[..2]
        );
        assert_eq!(offered(json!(["status"])).unwrap(), LEVELS[..1]);
        assert_eq!(
            offered(json!(["status", "git", "read", "administer"])).unwrap(),
            LEVELS[..3]
        );
        for refused in [
            json!([]),
            json!(["read"]),
            json!(["status", "read"]),
            json!(["git", "status"]),
            json!(["status", "status"]),
            json!("read"),
        ] {
            assert!(offered(refused.clone()).is_err(), "{refused}");
        }
    }

    #[test]
    fn the_first_two_levels_are_requested_so_that_older_services_understand_them() {
        assert_eq!(request_body(ClientLevel::Status, false), json!({}));
        assert_eq!(
            request_body(ClientLevel::Git, false),
            json!({"includeGitStatus":true})
        );
        assert_eq!(
            request_body(ClientLevel::Git, true),
            json!({"includeGitStatus":true,"includeTerminalProfiles":true})
        );
        assert_eq!(
            request_body(ClientLevel::Read, false),
            json!({"level":"read"})
        );
    }

    #[test]
    fn only_a_renewal_carries_a_new_end_and_only_the_agreed_one() {
        let now = 1_800_000_000_000;
        let at = |ms| {
            chrono::DateTime::from_timestamp_millis(ms)
                .unwrap()
                .to_rfc3339()
        };
        let mut intent = approval_intent();
        assert_eq!(renewed_until(&intent, now), Ok(None));
        intent.grant_expires_at = Some(at(now + 29 * DAY_MS));
        assert!(renewed_until(&intent, now).is_err());
        intent.action = DecisionAction::RenewClient;
        assert_eq!(renewed_until(&intent, now), Ok(Some(now + 29 * DAY_MS)));
        for days in [-1, 1, 27, 31, 365] {
            intent.grant_expires_at = Some(at(now + days * DAY_MS));
            assert!(renewed_until(&intent, now).is_err(), "{days}");
        }
        for wrong in [None, Some("soon".to_owned())] {
            intent.grant_expires_at = wrong;
            assert!(renewed_until(&intent, now).is_err());
        }
    }

    #[test]
    fn a_decision_counts_only_when_the_service_shows_exactly_what_was_confirmed() {
        let grant = Uuid::from_u128(2);
        let until = "2027-01-25T12:00:00.123Z";
        let snapshot = |status: &str, level: ClientLevel, until: &str| {
            let mut input = wire();
            let tools = json!(level.scopes());
            input["canRequestClient"] = json!(false);
            input["allowedTools"] = tools.clone();
            input["clientGrant"] = json!({"grant_id":grant,"status":status,"allowed_tools":tools,"expires_at":until,"revoked_at":null});
            sanitize_snapshot(input).unwrap()
        };
        let pending = |action, level: ClientLevel, until: Option<&str>| PendingReview {
            id: Uuid::from_u128(3),
            context: OwnerContext {
                generation: 0,
                uid: String::new(),
                target_client: None,
            },
            action,
            grant_id: grant,
            target_client_id: Uuid::parse_str("11111111-1111-4111-8111-111111111111").unwrap(),
            intent_id: Uuid::from_u128(4),
            nonce: Zeroizing::new(String::new()),
            factor_id: Uuid::from_u128(5),
            auth_challenge_id: Uuid::from_u128(6),
            expires_at: 0,
            allowed_tools: tools(level.scopes()),
            grant_expires_at: until.map(|time| parse_time(time).unwrap()),
        };
        use ClientLevel::{Git, Read};
        use DecisionAction::{ApproveClient, RenewClient, RevokeClient};
        let read = snapshot("approved", Read, until);
        assert!(decided(&pending(ApproveClient, Read, None), &read));
        assert!(decided(&pending(RenewClient, Read, Some(until)), &read));
        assert!(!decided(&pending(RenewClient, Git, Some(until)), &read));
        assert!(!decided(
            &pending(RenewClient, Read, Some("2027-01-25T12:00:00.124Z")),
            &read
        ));
        assert!(!decided(&pending(RevokeClient, Read, None), &read));
        let mut another = pending(ApproveClient, Read, None);
        another.grant_id = Uuid::from_u128(8);
        assert!(!decided(&another, &read));
        let waiting = snapshot("pending", Read, until);
        assert!(!decided(&pending(ApproveClient, Read, None), &waiting));
        let gone = sanitize_snapshot(wire()).unwrap();
        assert!(decided(&pending(RevokeClient, Read, None), &gone));
        assert!(!decided(&pending(RenewClient, Read, Some(until)), &gone));
        let mut other = pending(RevokeClient, Read, None);
        other.target_client_id = Uuid::from_u128(9);
        assert!(!decided(&other, &gone));
    }

    #[test]
    fn a_request_names_its_client_and_without_one_means_the_first() {
        let named = |client| {
            let request = for_client(reqwest::Client::new().get(ORIGIN), client)
                .build()
                .unwrap();
            let header = request.headers().get(TARGET_CLIENT_HEADER);
            header.map(|value| value.to_str().unwrap().to_owned())
        };
        let client = Uuid::from_u128(4);
        assert_eq!(named(Some(client)), Some(client.to_string()));
        assert_eq!(named(None), None);
    }

    #[test]
    fn a_snapshot_must_be_about_the_client_the_app_asked_for() {
        let snapshot = sanitize_snapshot(wire()).unwrap();
        let mut context = OwnerContext {
            generation: 0,
            uid: String::new(),
            target_client: None,
        };
        assert!(check_target(&context, &snapshot).is_ok());
        context.target_client = Some(snapshot.target_client.id);
        assert!(check_target(&context, &snapshot).is_ok());
        context.target_client = Some(Uuid::from_u128(9));
        assert!(check_target(&context, &snapshot).is_err());
    }

    #[test]
    fn listed_clients_are_unique_named_only_when_available_and_never_a_permission() {
        let list = json!({"version":1,"source":"katosync-owner-clients","clients":[
            {"id":Uuid::from_u128(1),"name":"KatoSync ChatGPT","available":true,
             "grant":{"status":"approved","expiresAt":"2027-01-01T00:00:00Z","grantId":"private"}},
            {"id":Uuid::from_u128(2),"name":"KatoSync Claude","available":true,"grant":null},
            {"id":Uuid::from_u128(3),"name":null,"available":false,"grant":null}],
            "deviceAccessEnabled":false,"remoteExecutionAllowed":false});
        let public = serde_json::to_value(sanitize_clients(list.clone()).unwrap()).unwrap();
        assert_eq!(public["protocol"], "katosync-remote-mcp-clients-v1");
        assert_eq!(public["clients"][1]["name"], "KatoSync Claude");
        assert_eq!(public["clients"][0]["grant"]["status"], "approved");
        assert!(public["clients"][0]["grant"].get("grantId").is_none());
        for (pointer, value) in [
            ("/version", json!(2)),
            ("/source", json!("katosync-owner-review")),
            ("/clients", json!([])),
            ("/clients/1/id", json!(Uuid::from_u128(1))),
            ("/clients/1/id", json!(Uuid::nil())),
            ("/clients/1/name", json!(" ")),
            ("/clients/1/name", json!(null)),
            ("/clients/2/available", json!(true)),
            ("/clients/2/name", json!("KatoSync Test")),
            ("/clients/0/grant/status", json!("revoked")),
            ("/clients/0/grant/expiresAt", json!("soon")),
            ("/deviceAccessEnabled", json!(true)),
            ("/remoteExecutionAllowed", json!(true)),
        ] {
            let mut changed = list.clone();
            *changed.pointer_mut(pointer).unwrap() = value;
            assert!(sanitize_clients(changed).is_err(), "{pointer}");
        }
    }

    #[test]
    fn sanitized_native_receipt_drops_server_private_fields() {
        let mut input = wire();
        input["access_token"] = json!("must-not-cross-ipc");
        input["nonce"] = json!("private");
        input["targetClient"]["authChallengeId"] = json!("private");
        let serialized = serde_json::to_value(sanitize_snapshot(input).unwrap()).unwrap();
        assert!(serialized.get("access_token").is_none());
        assert!(serialized.get("nonce").is_none());
        assert!(serialized["targetClient"].get("authChallengeId").is_none());
    }

    fn approval_intent() -> WireIntent {
        WireIntent {
            version: 1,
            intent_id: Uuid::from_u128(3),
            nonce: "A".repeat(43),
            expires_at: (chrono::Utc::now() + chrono::Duration::seconds(90)).to_rfc3339(),
            action: DecisionAction::ApproveClient,
            grant_id: Uuid::from_u128(2),
            expected_revision: "a".repeat(64),
            target_client: TargetClient {
                id: Uuid::from_u128(1),
                name: "ChatGPT".into(),
            },
            allowed_tools: tools(ClientLevel::Status.scopes()),
            grant_expires_at: None,
            device_access_enabled: false,
        }
    }

    #[test]
    fn prepared_intent_is_bound_to_exact_action_grant_target_revision_and_expiry() {
        let mut intent = approval_intent();
        let client = intent.target_client.id;
        let grant = intent.grant_id;
        let revision = intent.expected_revision.clone();
        let current = now_ms();
        assert!(validate_intent(
            &intent,
            DecisionAction::ApproveClient,
            grant,
            &revision,
            client,
            current
        )
        .is_ok());
        assert!(validate_intent(
            &intent,
            DecisionAction::RevokeClient,
            grant,
            &revision,
            client,
            current
        )
        .is_err());
        assert!(validate_intent(
            &intent,
            DecisionAction::ApproveClient,
            Uuid::from_u128(4),
            &revision,
            client,
            current
        )
        .is_err());
        assert!(validate_intent(
            &intent,
            DecisionAction::ApproveClient,
            grant,
            &"b".repeat(64),
            client,
            current
        )
        .is_err());
        assert!(validate_intent(
            &intent,
            DecisionAction::ApproveClient,
            grant,
            &revision,
            Uuid::from_u128(4),
            current
        )
        .is_err());
        intent.expires_at = (chrono::Utc::now() - chrono::Duration::seconds(1)).to_rfc3339();
        assert!(validate_intent(
            &intent,
            DecisionAction::ApproveClient,
            grant,
            &revision,
            client,
            current
        )
        .is_err());
    }
}
