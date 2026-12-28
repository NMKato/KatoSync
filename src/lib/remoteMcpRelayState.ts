// Created by NMKato Solutions
// Presence observations never grant device access or remote job permission.
import { parseRemoteMcpRunningCommands, type RemoteMcpRunningCommand } from "./remoteMcpCommands.ts";
export const REMOTE_MCP_MAX_PROJECTS = 20;
export const REMOTE_MCP_READING_TOOLS = ["katosync_git_status", "katosync_list_directory", "katosync_read_file",
  "katosync_search", "katosync_git_log", "katosync_git_diff",
  "katosync_list_commands", "katosync_run_command", "katosync_read_output", "katosync_stop_command"] as const;
/** One answered question of a chat. The answer itself is never kept. */
export interface RemoteMcpReading {
  at: number; tool: typeof REMOTE_MCP_READING_TOOLS[number]; projectId: string; subject: string; errorCode: string | null;
}
export interface RemoteMcpRelaySnapshot {
  state: "idle" | "connecting" | "connected" | "reconnecting" | "blocked";
  lastHeartbeatAt: number | null;
  expiresAt: number | null;
  errorCode: string | null;
  deviceAccessEnabled: false;
  remoteJobsEnabled: false;
  readOnlyGitStatusEnabled: boolean;
  projectToolsEnabled: boolean;
  terminalProfilesEnabled: boolean;
  approvedProjectIds: string[];
  /** What was selected last, also after the connection ended. */
  selectedProjectIds: string[];
  /** Whether KatoSync connects again on its own. */
  remembered: boolean;
  readings: RemoteMcpReading[];
  /** Commands a chat has started, also while there is no connection. */
  runningCommands: RemoteMcpRunningCommand[];
}
const ERROR_CODE = /^[A-Z0-9_]{1,120}$/;
function parseReading(value: unknown): RemoteMcpReading | null {
  if (!value || typeof value !== "object") return null;
  const { at, tool, projectId, subject, errorCode } = value as Record<string, unknown>;
  if (!Number.isSafeInteger(at) || (at as number) < 0 || !(REMOTE_MCP_READING_TOOLS as readonly unknown[]).includes(tool) ||
      !isRemoteMcpProjectId(projectId) || typeof subject !== "string" || subject.length > 1024 ||
      (errorCode !== null && (typeof errorCode !== "string" || !ERROR_CODE.test(errorCode)))) return null;
  return { at: at as number, tool: tool as RemoteMcpReading["tool"], projectId, subject, errorCode };
}
export function parseRemoteMcpRelaySnapshot(value: unknown): RemoteMcpRelaySnapshot | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const data = value as Record<string, unknown>;
  if (!["idle", "connecting", "connected", "reconnecting", "blocked"].includes(data.state as string) ||
      data.deviceAccessEnabled !== false || data.remoteJobsEnabled !== false ||
      (data.errorCode !== null && (typeof data.errorCode !== "string" || !ERROR_CODE.test(data.errorCode)))) return null;
  for (const key of ["lastHeartbeatAt", "expiresAt"] as const) {
    if (data[key] !== null && (!Number.isSafeInteger(data[key]) || (data[key] as number) < 0)) return null;
  }
  if (data.state === "connected" && (data.lastHeartbeatAt === null || data.expiresAt === null ||
      (data.expiresAt as number) <= (data.lastHeartbeatAt as number))) return null;
  const gitEnabled = data.readOnlyGitStatusEnabled ?? false, remembered = data.remembered ?? false;
  const projectIds = parseProjectIds(data.approvedProjectIds), selectedIds = parseProjectIds(data.selectedProjectIds);
  if (typeof gitEnabled !== "boolean" || typeof remembered !== "boolean" || !projectIds || !selectedIds ||
      gitEnabled !== (projectIds.length > 0) || (gitEnabled && data.state !== "connected")) return null;
  const terminalEnabled = data.terminalProfilesEnabled ?? false, toolsEnabled = data.projectToolsEnabled ?? false;
  if ([terminalEnabled, toolsEnabled].some(flag => typeof flag !== "boolean" || (flag && !gitEnabled))) return null;
  const readings = Array.isArray(data.readings ?? []) ? ((data.readings ?? []) as unknown[]).map(parseReading) : [null];
  const runningCommands = parseRemoteMcpRunningCommands(data.runningCommands ?? []);
  if (readings.length > 30 || readings.includes(null) || !runningCommands) return null;
  return { state: data.state as RemoteMcpRelaySnapshot["state"],
    lastHeartbeatAt: data.lastHeartbeatAt as number | null, expiresAt: data.expiresAt as number | null,
    errorCode: data.errorCode as string | null, deviceAccessEnabled: false, remoteJobsEnabled: false,
    readOnlyGitStatusEnabled: gitEnabled, projectToolsEnabled: toolsEnabled as boolean,
    terminalProfilesEnabled: terminalEnabled as boolean, approvedProjectIds: projectIds, selectedProjectIds: selectedIds,
    remembered, readings: readings as RemoteMcpReading[], runningCommands };
}
function parseProjectIds(value: unknown = []): string[] | null {
  return Array.isArray(value) && value.length <= REMOTE_MCP_MAX_PROJECTS && new Set(value).size === value.length &&
    value.every(isRemoteMcpProjectId) ? [...value] : null;
}
/** A receipt that is no longer fresh. What was asked before stays visible. */
export function remoteMcpRelayStale(snapshot: RemoteMcpRelaySnapshot): RemoteMcpRelaySnapshot {
  return { ...snapshot, state: "reconnecting", lastHeartbeatAt: null, expiresAt: null, readOnlyGitStatusEnabled: false,
    projectToolsEnabled: false, terminalProfilesEnabled: false, approvedProjectIds: [] };
}
export function isRemoteMcpProjectId(value: unknown): value is string {
  return typeof value === "string" && /^[A-Za-z0-9._-]{1,140}$/.test(value) && value !== "." && value !== "..";
}
export interface RemoteMcpProjectOption { id: string; name: string }
export function parseRemoteMcpProjectOptions(value: unknown): RemoteMcpProjectOption[] | null {
  if (!Array.isArray(value) || value.length > 80) return null;
  const options: RemoteMcpProjectOption[] = [];
  for (const entry of value) {
    if (!entry || typeof entry !== "object" || !isRemoteMcpProjectId(entry.id) ||
        typeof entry.name !== "string" || !entry.name.trim() || entry.name.length > 100 ||
        /[\u0000-\u001f\u007f]/.test(entry.name) || options.some(option => option.id === entry.id)) return null;
    options.push({ id: entry.id, name: entry.name });
  }
  return options;
}
export function isRemoteMcpRelayLive(snapshot: RemoteMcpRelaySnapshot | null, nowMs: number): boolean {
  return !!snapshot && snapshot.state === "connected" && Number.isFinite(nowMs) &&
    snapshot.lastHeartbeatAt !== null && snapshot.expiresAt !== null &&
    snapshot.lastHeartbeatAt <= nowMs && nowMs - snapshot.lastHeartbeatAt < 15_000 && nowMs < snapshot.expiresAt;
}
export function remoteMcpRelayActive(snapshot: RemoteMcpRelaySnapshot | null): boolean {
  return !!snapshot && ["connecting", "connected", "reconnecting"].includes(snapshot.state);
}
