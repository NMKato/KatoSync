// Created by NMKato Solutions
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { isRemoteMcpRelayLive, parseRemoteMcpRelaySnapshot, remoteMcpRelayActive, remoteMcpRelayStale, parseRemoteMcpProjectOptions,
  REMOTE_MCP_MAX_PROJECTS, REMOTE_MCP_READING_TOOLS } from "../src/lib/remoteMcpRelayState.ts";
import de from "../src/i18n/locales/de.ts";
const now = 1_800_000_000_000;
const receipt = { state: "connected", lastHeartbeatAt: now - 1000, expiresAt: now + 14_000,
  errorCode: null, deviceAccessEnabled: false, remoteJobsEnabled: false };
test("only a fresh native ACK presents MCP presence as connected", () => {
  const status = parseRemoteMcpRelaySnapshot(receipt)!;
  assert.ok(status); assert.equal(isRemoteMcpRelayLive(status, now), true);
  assert.equal(isRemoteMcpRelayLive(status, now + 14_000), false);
  assert.equal(isRemoteMcpRelayLive({ ...status, expiresAt: now + 90_000 }, now + 14_000), false);
  assert.equal(isRemoteMcpRelayLive(status, now - 1001), false);
  assert.equal(isRemoteMcpRelayLive(status, Number.NaN), false);
});
test("Git capability requires a bounded explicit project selection on a live receipt", () => {
  const enabled = { ...receipt, readOnlyGitStatusEnabled: true, approvedProjectIds: ["katosync"] };
  assert.deepEqual(parseRemoteMcpRelaySnapshot(enabled)?.approvedProjectIds, ["katosync"]);
  for (const changed of [{ approvedProjectIds: [] }, { readOnlyGitStatusEnabled: false }, { state: "blocked" },
    { approvedProjectIds: ["katosync", "katosync"] }, { approvedProjectIds: ["../foreign"] },
    { approvedProjectIds: ["."] }, { approvedProjectIds: Array.from({ length: 21 }, (_, i) => `repo-${i}`) }])
    assert.equal(parseRemoteMcpRelaySnapshot({ ...enabled, ...changed }), null);
  assert.ok(parseRemoteMcpRelaySnapshot({ ...enabled, approvedProjectIds: Array.from({ length: 20 }, (_, i) => `repo-${i}`) }));
  assert.equal(parseRemoteMcpRelaySnapshot(receipt)?.readOnlyGitStatusEnabled, false);
});
test("native project choices expose stable IDs and names without registry paths", () => {
  assert.deepEqual(parseRemoteMcpProjectOptions([{ id: "katosync", name: "KatoSync", rootPath: "/private/local/repo" }]), [{ id: "katosync", name: "KatoSync" }]);
  for (const input of [[{ id: "../x", name: "X" }], [{ id: "..", name: "X" }],
    [{ id: "katosync", name: "X" }, { id: "katosync", name: "Y" }], [{ id: "x", name: "secret\nline" }]])
    assert.equal(parseRemoteMcpProjectOptions(input), null);
});
test("presence cannot imply device consent or job permission", () => {
  for (const changed of [{ deviceAccessEnabled: true }, { remoteJobsEnabled: true },
    { state: "approved" }, { lastHeartbeatAt: null }, { expiresAt: null },
    { expiresAt: now - 1000 }, { errorCode: "private diagnostic text" }])
    assert.equal(parseRemoteMcpRelaySnapshot({ ...receipt, ...changed }), null);
  const parsed = parseRemoteMcpRelaySnapshot({ ...receipt, access_token: "private" })!;
  assert.equal("access_token" in parsed, false);
});
test("waiting, retries, blocked and stopped states do not display a live ACK", () => {
  for (const state of ["idle", "connecting", "reconnecting", "blocked"] as const) {
    const status = parseRemoteMcpRelaySnapshot({ ...receipt, state })!;
    assert.equal(isRemoteMcpRelayLive(status, now), false);
    assert.equal(remoteMcpRelayActive(status), state === "connecting" || state === "reconnecting");
  }
});
test("project tools need approved projects, and a lost connection claims neither", () => {
  const reading = { at: now - 500, tool: "katosync_read_file", projectId: "katosync", subject: "src/App.tsx", errorCode: null };
  const live = { ...receipt, readOnlyGitStatusEnabled: true, approvedProjectIds: ["katosync"], projectToolsEnabled: true, readings: [reading] };
  const status = parseRemoteMcpRelaySnapshot(live)!;
  assert.equal(status.projectToolsEnabled, true);
  assert.equal(parseRemoteMcpRelaySnapshot(receipt)?.projectToolsEnabled, false);
  assert.equal(parseRemoteMcpRelaySnapshot({ ...live, readOnlyGitStatusEnabled: false, approvedProjectIds: [] }), null);
  assert.equal(parseRemoteMcpRelaySnapshot({ ...live, projectToolsEnabled: "yes" }), null);
  const stale = remoteMcpRelayStale(status);
  assert.deepEqual([stale.state, stale.projectToolsEnabled, stale.readOnlyGitStatusEnabled, stale.approvedProjectIds, stale.expiresAt], ["reconnecting", false, false, [], null]);
  assert.deepEqual(stale.readings, [reading]);
});
test("the last selection, and whether it comes back on its own, is known in every state", () => {
  const read = (changed: object) => parseRemoteMcpRelaySnapshot({ ...receipt, ...changed });
  const kept = { selectedProjectIds: ["katosync", "zweites"], remembered: true };
  for (const state of ["idle", "blocked", "connected"]) {
    const { selectedProjectIds, remembered } = read({ state, ...kept })!;
    assert.deepEqual({ selectedProjectIds, remembered }, kept, state);
  }
  const { selectedProjectIds, remembered } = remoteMcpRelayStale(read(kept)!);
  assert.deepEqual({ selectedProjectIds, remembered }, kept);
  assert.deepEqual([read({})!.selectedProjectIds, read({})!.remembered], [[], false]);
  for (const bad of [{ remembered: "yes" }, { selectedProjectIds: "katosync" }, { selectedProjectIds: ["../foreign"] },
    { selectedProjectIds: ["katosync", "katosync"] }, { selectedProjectIds: Array.from({ length: 21 }, (_, i) => `repo-${i}`) }])
    assert.equal(read(bad), null, JSON.stringify(bad));
});
test("the list of requests shows what was asked and never an answer or a private diagnostic", () => {
  const reading = { at: now - 500, tool: "katosync_search", projectId: "katosync", subject: "sessionMs", errorCode: null };
  const read = (...readings: unknown[]) => parseRemoteMcpRelaySnapshot({ ...receipt, state: "idle", readings })?.readings ?? null;
  assert.deepEqual(read({ ...reading, result: "private file content" }), [reading]);
  assert.deepEqual(read({ ...reading, errorCode: "PATH_PROTECTED" })?.map(entry => entry.errorCode), ["PATH_PROTECTED"]);
  assert.deepEqual(read(), []);
  assert.equal(read(...Array(30).fill(reading))?.length, 30); assert.equal(read(...Array(31).fill(reading)), null);
  for (const bad of [{ at: -1 }, { at: 1.5 }, { tool: "terminal.run" }, { projectId: "../foreign" }, { subject: null }, { subject: "x".repeat(1025) },
    { errorCode: "could not read /Users/private" }, { errorCode: undefined }])
    assert.equal(read({ ...reading, ...bad }), null, JSON.stringify(bad));
  assert.equal(parseRemoteMcpRelaySnapshot({ ...receipt, readings: "none" }), null);
});
test("the native part and the page agree on tools and the number of projects", () => {
  const native = (file: string) => readFileSync(new URL(`../src-tauri/src/remote_mcp_relay/${file}`, import.meta.url), "utf8");
  const tools = native("project_contract.rs").match(/const TOOLS: \[&str; \d+\] = \[([^\]]*)\]/)![1].match(/katosync_[a-z_]+/g);
  assert.deepEqual(REMOTE_MCP_READING_TOOLS, tools);
  for (const tool of REMOTE_MCP_READING_TOOLS) assert.ok(de[`remoteMcp.reading.${tool}`], tool);
  assert.match(native("git_status.rs"), new RegExp(`MAX_PROJECTS: usize = ${REMOTE_MCP_MAX_PROJECTS};`));
});
