// Created by Nikolas Kato on 28.12.2026
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseRemoteMcpProjectCommands, parseRemoteMcpRunningCommands, remoteMcpCommandRefusal } from "../src/lib/remoteMcpCommands.ts";
import { parseRemoteMcpRelaySnapshot, remoteMcpRelayStale } from "../src/lib/remoteMcpRelayState.ts";
import de from "../src/i18n/locales/de.ts";

// A checkout on Windows may end its lines with CRLF.
const native = (file: string) => readFileSync(new URL(`../src-tauri/src/${file}`, import.meta.url), "utf8").replace(/\r\n/g, "\n");
const approved = { id: "npm-run-test", line: "npm run test", folder: "" };
const suggestion = { line: "cargo test", folder: "src-tauri", script: null };
const running = { runId: "0a1b2c3d-0000-4000-8000-000000000000", projectId: "katosync", line: "npm run test", folder: "apps/website", startedAt: 1_800_000_000_000 };

test("the page shows only commands the native part describes completely", () => {
  const known = { approved: [approved], suggestions: [suggestion, { ...suggestion, script: "vitest run" }] };
  assert.deepEqual(parseRemoteMcpProjectCommands(known), known);
  assert.deepEqual(parseRemoteMcpProjectCommands({ approved: [], suggestions: [] }), { approved: [], suggestions: [] });
  // Nothing else from the native part reaches the page.
  const more = { ...known, approved: [{ ...approved, program: "/private/bin/npm" }] };
  assert.deepEqual(parseRemoteMcpProjectCommands(more), known);
  for (const changed of [null, [], {}, { approved: [approved] }, { ...known, approved: [{ ...approved, id: "../npm" }] },
    { ...known, approved: [{ ...approved, line: "" }] }, { ...known, approved: [{ ...approved, line: "x".repeat(501) }] },
    { ...known, approved: [null] }, { ...known, approved: Array(51).fill(approved) }, { ...known, suggestions: Array(61).fill(suggestion) },
    { ...known, suggestions: [{ ...suggestion, script: 3 }] }, { ...known, suggestions: [{ ...suggestion, folder: undefined }] }])
    assert.equal(parseRemoteMcpProjectCommands(changed), null, JSON.stringify(changed)?.slice(0, 90));
  assert.ok(parseRemoteMcpProjectCommands({ approved: Array(50).fill(approved), suggestions: Array(60).fill(suggestion) }));
});

test("a running command stays visible without a connection", () => {
  const status = { state: "idle", lastHeartbeatAt: null, expiresAt: null, errorCode: null, deviceAccessEnabled: false,
    remoteJobsEnabled: false, runningCommands: [running] };
  const seen = parseRemoteMcpRelaySnapshot(status)!;
  assert.deepEqual(seen.runningCommands, [running]);
  assert.deepEqual(remoteMcpRelayStale(seen).runningCommands, [running]);
  assert.deepEqual(parseRemoteMcpRelaySnapshot({ ...status, runningCommands: undefined })?.runningCommands, []);
  for (const changed of [{ runId: "1" }, { projectId: "../x" }, { line: "" }, { startedAt: -1 }, { startedAt: "now" }]) {
    assert.equal(parseRemoteMcpRunningCommands([{ ...running, ...changed }]), null, JSON.stringify(changed));
    assert.equal(parseRemoteMcpRelaySnapshot({ ...status, runningCommands: [{ ...running, ...changed }] }), null);
  }
  assert.equal(parseRemoteMcpRunningCommands([running, running, running]), null);
});

test("every refusal of the native part has a text", () => {
  const codes = new Set(native("remote_mcp_relay/project_commands.rs").match(/REMOTE_MCP_COMMAND_[A-Z_]+/g));
  // The page never sends an empty line.
  codes.delete("REMOTE_MCP_COMMAND_EMPTY");
  assert.equal(codes.size, 8);
  for (const code of codes) {
    const refusal = remoteMcpCommandRefusal(code);
    assert.equal(`REMOTE_MCP_COMMAND_${refusal}`, code);
    assert.ok(de[`remoteMcp.command.refused.${refusal}`]);
  }
  for (const other of ["REMOTE_MCP_OWNER_CHANGED", "", undefined, new Error("REMOTE_MCP_COMMAND_KNOWN")])
    assert.equal(remoteMcpCommandRefusal(other), "FAILED");
});

test("only the owner decides on this device, and the app ends what is left", () => {
  const relay = native("remote_mcp_relay.rs"), lib = native("lib.rs");
  // No tool of a chat approves or changes a command.
  const tools = native("remote_mcp_relay/project_contract.rs").match(/TOOLS: \[&str; \d+\] = \[([^\]]+)\]/)![1];
  assert.deepEqual(tools.match(/katosync_\w*command\w*/g), ["katosync_list_commands", "katosync_run_command", "katosync_stop_command"]);
  assert.match(relay, /RUNS\.stop_all\(\)/);
  assert.match(lib, /if let RunEvent::Exit = event \{\s*tauri::async_runtime::block_on\(remote_mcp_relay::end_commands\(\)\);/);
  for (const command of ["remote_mcp_relay_commands", "remote_mcp_relay_stop_command"])
    assert.match(lib, new RegExp(`\\n {12}${command},\\n`), command);
});
