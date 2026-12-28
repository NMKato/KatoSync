// Created by Nikolas Kato on 28.12.2026
// Commands a chat may start. Only the owner approves them, line by line, on this device.
import { isRemoteMcpProjectId } from "./remoteMcpRelayState.ts";

export const REMOTE_MCP_COMMAND_LENGTH = 500;
export interface RemoteMcpApprovedCommand { id: string; line: string; folder: string }
/** `script` is what stands behind a script of the project. */
export interface RemoteMcpSuggestion { line: string; folder: string; script: string | null }
export interface RemoteMcpProjectCommands { approved: RemoteMcpApprovedCommand[]; suggestions: RemoteMcpSuggestion[] }
export interface RemoteMcpRunningCommand { runId: string; projectId: string; line: string; folder: string; startedAt: number }

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const ID = /^[a-z0-9][a-z0-9-]{0,63}$/;
type Fields = Record<string, unknown>;
const text = (value: unknown, max: number): value is string => typeof value === "string" && value.length <= max;
const place = ({ line, folder }: Fields) => text(line, REMOTE_MCP_COMMAND_LENGTH) && line !== "" && text(folder, 1024);

function each<T>(value: unknown, max: number, read: (fields: Fields) => T | null): T[] | null {
  if (!Array.isArray(value) || value.length > max) return null;
  const items = value.map(item => item && typeof item === "object" ? read(item as Fields) : null);
  return items.includes(null) ? null : items as T[];
}

export function parseRemoteMcpProjectCommands(value: unknown): RemoteMcpProjectCommands | null {
  if (!value || typeof value !== "object") return null;
  const approved = each((value as Fields).approved, 50, item => place(item) && text(item.id, 64) && ID.test(item.id)
    ? { id: item.id, line: item.line as string, folder: item.folder as string } : null);
  const suggestions = each((value as Fields).suggestions, 60, item => place(item) && (item.script === null || typeof item.script === "string")
    ? { line: item.line as string, folder: item.folder as string, script: item.script as string | null } : null);
  return approved && suggestions ? { approved, suggestions } : null;
}

export function parseRemoteMcpRunningCommands(value: unknown): RemoteMcpRunningCommand[] | null {
  return each(value, 2, item => place(item) && typeof item.runId === "string" && UUID.test(item.runId) &&
    isRemoteMcpProjectId(item.projectId) && Number.isSafeInteger(item.startedAt) && (item.startedAt as number) >= 0
    ? { runId: item.runId, projectId: item.projectId, line: item.line as string, folder: item.folder as string, startedAt: item.startedAt as number } : null);
}

const REFUSALS = ["TOO_LONG", "NEEDS_SHELL", "QUOTE_OPEN", "NEEDS_PASSWORD", "FOLDER_UNKNOWN", "PROGRAM_UNKNOWN", "KNOWN", "LIMIT"] as const;
export type RemoteMcpCommandRefusal = typeof REFUSALS[number] | "FAILED";
/** Why a line was not approved, in words the page knows. */
export function remoteMcpCommandRefusal(error: unknown): RemoteMcpCommandRefusal {
  return REFUSALS.find(code => error === `REMOTE_MCP_COMMAND_${code}`) ?? "FAILED";
}
