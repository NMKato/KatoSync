// Created by NMKato Solutions
// Public native receipts only. Credentials, server nonces and MFA challenges stay native.
/** How far an approval goes. Every level includes the ones before it. */
export const REMOTE_MCP_LEVELS = ["status", "git", "read", "run", "write"] as const;
export type RemoteMcpLevel = typeof REMOTE_MCP_LEVELS[number];
export type RemoteMcpDecision = "approve_client" | "revoke_client" | "renew_client";
export interface RemoteMcpOwnerSnapshot {
  protocol: "katosync-remote-mcp-owner-v1";
  targetClient: { id: string; name: string };
  clientGrant: { id: string; status: "pending" | "approved"; expiresAt: string } | null;
  allowedTools: string[];
  canRequestClient: boolean;
  canApprove: boolean;
  canRevoke: boolean;
  canRenew: boolean;
  offeredLevels: RemoteMcpLevel[];
  requiresMfa: true;
  approvalState: string;
  revision: string | null;
  factors: { id: string; friendlyName: string }[];
  deviceAccessEnabled: false;
  remoteExecutionAllowed: false;
}
export interface RemoteMcpPreparedReview {
  protocol: "katosync-remote-mcp-review-v1";
  reviewId: string;
  action: RemoteMcpDecision;
  targetClient: { id: string; name: string };
  allowedTools: string[];
  expiresAt: number;
  /** Until when a renewed approval would last. */
  grantExpiresAt: number | null;
}
type GrantState = { status: "pending" | "approved"; expiresAt: string };
export interface RemoteMcpListedClient {
  id: string;
  name: string | null;
  available: boolean;
  grant: GrantState | null;
}
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const object = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value);
const target = (value: unknown): value is { id: string; name: string } => object(value) &&
  typeof value.id === "string" && UUID.test(value.id) && typeof value.name === "string" &&
  value.name.trim().length > 0 && value.name.length <= 80;
const grantState = (value: unknown): value is Record<string, unknown> & GrantState => object(value) &&
  (value.status === "pending" || value.status === "approved") &&
  typeof value.expiresAt === "string" && Number.isFinite(Date.parse(value.expiresAt));
const SCOPES = ["devices.list", "device.status", "git.status", "project.read", "project.run", "project.write"];
const WITH_TERMINAL = ["devices.list", "device.status", "git.status", "terminal.run_profile"];
const exactly = (value: readonly unknown[], expected: readonly string[]) =>
  value.length === expected.length && expected.every(scope => value.includes(scope));
export const remoteMcpScopes = (level: RemoteMcpLevel): string[] => SCOPES.slice(0, REMOTE_MCP_LEVELS.indexOf(level) + 2);
/** The level behind an approval, or null if this app cannot say what it allows. */
export const remoteMcpLevel = (scopes: unknown): RemoteMcpLevel | null => !Array.isArray(scopes) ? null :
  exactly(scopes, WITH_TERMINAL) ? "git" : REMOTE_MCP_LEVELS.find(level => exactly(scopes, remoteMcpScopes(level))) ?? null;
export const isRemoteMcpScope = (value: unknown): value is string[] => remoteMcpLevel(value) !== null;
/** The text that says exactly what an approval allows. */
export const remoteMcpScopeText = (scopes: string[]) => scopes.includes("terminal.run_profile")
  ? "remoteMcp.owner.profileScope" as const : `remoteMcp.level.${remoteMcpLevel(scopes) ?? "write"}.scope` as const;

const DAY_MS = 86_400_000;
const RENEWAL_DAYS = 29;
/** The end of an approval for display, on its last day with the time. */
export function remoteMcpEnd(end: string | number, nowMs: number, lang: string): string {
  const at = new Date(end);
  return new Intl.DateTimeFormat(lang, { dateStyle: "medium", ...(at.getTime() - nowMs < DAY_MS ? { timeStyle: "short" as const } : {}) }).format(at);
}
/** From here on the app asks for a renewal by itself. */
export const remoteMcpEndsSoon = (end: string, nowMs: number): boolean => Date.parse(end) - nowMs < 5 * DAY_MS;
/** Announces a change of an approval to everything else that shows it. */
export const REMOTE_MCP_APPROVAL_CHANGED = "katosync:remote-mcp-approval-changed";
export interface RemoteMcpRenewal { id: string; name: string; expiresAt: string }
/** The approvals that end soon, or did a few days ago, and that can be renewed now. */
export async function remoteMcpRenewalsDue(invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>,
  nowMs: number): Promise<RemoteMcpRenewal[]> {
  const clients = parseRemoteMcpClients(await invoke("remote_mcp_owner_clients"));
  if (!clients) throw new Error("invalid_native_receipt");
  const names = clients.map(client => client.name), due: RemoteMcpRenewal[] = [];
  for (const { id, name, grant } of clients) {
    if (!name || grant?.status !== "approved" || Math.abs(Date.parse(grant.expiresAt) - nowMs) >= 5 * DAY_MS) continue;
    const owner = parseRemoteMcpOwnerSnapshot(await invoke("remote_mcp_owner_snapshot", { clientId: id }));
    if (owner?.targetClient.id === id && owner.canRenew) due.push({ id, name: remoteMcpClientLabel(name, names), expiresAt: grant.expiresAt });
  }
  return due;
}

export function parseRemoteMcpOwnerSnapshot(value: unknown): RemoteMcpOwnerSnapshot | null {
  if (!object(value) || value.protocol !== "katosync-remote-mcp-owner-v1" || !target(value.targetClient) ||
      !isRemoteMcpScope(value.allowedTools) || value.requiresMfa !== true ||
      value.deviceAccessEnabled !== false || value.remoteExecutionAllowed !== false ||
      ![value.canRequestClient, value.canApprove, value.canRevoke, value.canRenew].every(flag => typeof flag === "boolean") ||
      !Array.isArray(value.offeredLevels) || !value.offeredLevels.length ||
      value.offeredLevels.some((level, index) => level !== REMOTE_MCP_LEVELS[index]) ||
      typeof value.approvalState !== "string" || !/^[a-z_]{1,80}$/.test(value.approvalState) ||
      (value.revision !== null && (typeof value.revision !== "string" || !/^[A-Za-z0-9_-]{8,256}$/.test(value.revision))) ||
      !Array.isArray(value.factors) || value.factors.length > 10) return null;
  const factors: RemoteMcpOwnerSnapshot["factors"] = [];
  for (const factor of value.factors) {
    if (!object(factor) || typeof factor.id !== "string" || !UUID.test(factor.id) ||
        typeof factor.friendlyName !== "string" || factor.friendlyName.length > 80 ||
        factors.some(item => item.id === factor.id)) return null;
    factors.push({ id: factor.id, friendlyName: factor.friendlyName });
  }
  let clientGrant: RemoteMcpOwnerSnapshot["clientGrant"] = null;
  if (value.clientGrant !== null) {
    const grant = value.clientGrant;
    if (!object(grant) || typeof grant.id !== "string" || !UUID.test(grant.id) || !grantState(grant)) return null;
    clientGrant = { id: grant.id as string, status: grant.status, expiresAt: grant.expiresAt };
  }
  if ((value.canRequestClient && clientGrant !== null) ||
      (value.canApprove && (clientGrant?.status !== "pending" || !value.revision || !factors.length)) ||
      ((value.canRevoke || value.canRenew) && (clientGrant?.status !== "approved" || !value.revision || !factors.length))) return null;
  return {
    protocol: "katosync-remote-mcp-owner-v1", targetClient: { id: value.targetClient.id, name: value.targetClient.name }, clientGrant,
    allowedTools: [...value.allowedTools], canRequestClient: value.canRequestClient as boolean,
    canApprove: value.canApprove as boolean, canRevoke: value.canRevoke as boolean,
    canRenew: value.canRenew as boolean, offeredLevels: [...value.offeredLevels],
    requiresMfa: true, approvalState: value.approvalState, revision: value.revision as string | null,
    factors, deviceAccessEnabled: false, remoteExecutionAllowed: false,
  };
}

/** Every client this service can serve, the one used without a choice first. */
export function parseRemoteMcpClients(value: unknown): RemoteMcpListedClient[] | null {
  if (!object(value) || value.protocol !== "katosync-remote-mcp-clients-v1" ||
      !Array.isArray(value.clients) || value.clients.length < 1 || value.clients.length > 10) return null;
  const clients: RemoteMcpListedClient[] = [];
  for (const client of value.clients) {
    if (!object(client) || typeof client.id !== "string" || !UUID.test(client.id) ||
        clients.some(item => item.id === client.id)) return null;
    const { id, name, available, grant } = client;
    if (available === true && target({ id, name }) && (grant === null || grantState(grant))) {
      clients.push({ id, name: name as string, available, grant: grant && { status: grant.status, expiresAt: grant.expiresAt } });
    } else if (available === false && name === null && grant === null) {
      clients.push({ id, name, available, grant });
    } else return null;
  }
  return clients;
}

/** Short name for switch and heading. Every review shows the full registered name. */
export function remoteMcpClientLabel(name: string, all: readonly (string | null)[] = [name]): string {
  const short = ["ChatGPT", "Claude"].find(known => name.includes(known));
  return short && all.filter(other => other?.includes(short)).length <= 1 ? short : name;
}

export function parseRemoteMcpPreparedReview(value: unknown, expected: {
  action: RemoteMcpDecision; targetClientId: string; nowMs: number; allowedTools?: readonly string[];
}): RemoteMcpPreparedReview | null {
  // Only a renewal has a new end, and only the agreed one.
  const agreed = (end: unknown) => expected.action === "renew_client"
    ? Number.isSafeInteger(end) && Math.abs(end as number - expected.nowMs - RENEWAL_DAYS * DAY_MS) <= DAY_MS : end === null;
  if (!object(value) || value.protocol !== "katosync-remote-mcp-review-v1" ||
      typeof value.reviewId !== "string" || !UUID.test(value.reviewId) ||
      value.action !== expected.action || !target(value.targetClient) ||
      value.targetClient.id !== expected.targetClientId || !isRemoteMcpScope(value.allowedTools) ||
      !exactly(value.allowedTools, expected.allowedTools ?? remoteMcpScopes("status")) || !agreed(value.grantExpiresAt) ||
      !Number.isSafeInteger(value.expiresAt) || (value.expiresAt as number) <= expected.nowMs ||
      (value.expiresAt as number) > expected.nowMs + 5 * 60_000) return null;
  return { protocol: "katosync-remote-mcp-review-v1", reviewId: value.reviewId,
    action: expected.action, targetClient: { id: value.targetClient.id, name: value.targetClient.name },
    allowedTools: [...value.allowedTools], expiresAt: value.expiresAt as number, grantExpiresAt: value.grantExpiresAt as number | null };
}

/** Offer setup only after the server confirms the absence of a verified factor. */
export function needsRemoteMcpEnrollment(snapshot: Pick<RemoteMcpOwnerSnapshot, "factors"> | null): boolean {
  return snapshot?.factors.length === 0;
}

export function remoteMcpOwnerRecovery(cause: unknown): "login" | "changed" | "mfa" | "unavailable" {
  const code = typeof cause === "string" && /^[A-Z0-9_]{1,120}$/.test(cause) ? cause : "";
  if (/SESSION_CHANGED|OWNER_CHANGED|REVIEW_EXPIRED|REVIEW_CHANGED|CANCELLED/.test(code)) return "changed";
  if (/LOGIN_REQUIRED|AUTH_REQUIRED/.test(code)) return "login";
  if (/MFA_REJECTED|TOTP_REJECTED|MFA_INVALID_CODE/.test(code)) return "mfa";
  return "unavailable";
}
