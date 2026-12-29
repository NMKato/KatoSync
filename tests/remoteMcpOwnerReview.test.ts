// Created by NMKato Solutions
import test from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { needsRemoteMcpEnrollment, isRemoteMcpScope, parseRemoteMcpClients, parseRemoteMcpOwnerSnapshot, parseRemoteMcpPreparedReview, remoteMcpClientLabel, remoteMcpEnd,
  remoteMcpEndsSoon, remoteMcpLevel, remoteMcpOwnerRecovery, remoteMcpRenewalsDue, remoteMcpScopes, remoteMcpScopeText, REMOTE_MCP_LEVELS } from "../src/lib/remoteMcpOwnerReview.ts";
import de from "../src/i18n/locales/de.ts";
const client = { id: "11111111-1111-4111-8111-111111111111", name: "ChatGPT KatoSync" };
const grant = { id: "22222222-2222-4222-8222-222222222222", status: "pending", expiresAt: "2026-12-01T00:00:00Z" };
const snapshot = { protocol: "katosync-remote-mcp-owner-v1", targetClient: client, clientGrant: grant,
  allowedTools: ["devices.list", "device.status"], canRequestClient: false, canApprove: true, canRevoke: false,
  canRenew: false, offeredLevels: ["status", "git", "read"], requiresMfa: true, approvalState: "review_required", revision: "revision_12345678",
  factors: [{ id: "33333333-3333-4333-8333-333333333333", friendlyName: "Authenticator" }],
  deviceAccessEnabled: false, remoteExecutionAllowed: false };

const DAY = 86_400_000;

test("owner review requires separate client target, MFA and exact read-only scope", () => {
  assert.ok(parseRemoteMcpOwnerSnapshot(snapshot));
  for (const changed of [
    { allowedTools: ["devices.list", "remote.exec"] }, { allowedTools: ["devices.list", "devices.list"] },
    { requiresMfa: false }, { deviceAccessEnabled: true }, { remoteExecutionAllowed: true },
    { clientGrant: null }, { revision: null }, { factors: [] }, { canRequestClient: true },
    { targetClient: { ...client, id: "actor-is-not-target" } },
    { canRevoke: true }, { canRenew: true }, { canRenew: undefined },
    { offeredLevels: [] }, { offeredLevels: undefined }, { offeredLevels: ["git"] }, { offeredLevels: ["status", "read"] },
    { offeredLevels: ["status", "status"] }, { offeredLevels: ["status", "git", "read", "run", "write", "delete"] },
  ]) assert.equal(parseRemoteMcpOwnerSnapshot({ ...snapshot, ...changed }), null);
});
test("pending-only server permits request display without inventing approval readiness", () => {
  const pending = parseRemoteMcpOwnerSnapshot({ ...snapshot, clientGrant: null,
    canRequestClient: true, canApprove: false, factors: [], revision: null,
    approvalState: "actor_target_mfa_bridge_required" });
  assert.ok(pending); assert.equal(pending.canApprove, false); assert.equal(pending.deviceAccessEnabled, false);
  assert.ok(parseRemoteMcpOwnerSnapshot({ ...snapshot, clientGrant: { ...grant, status: "approved" }, canApprove: false, canRevoke: true }));
});
test("a prepared decision cannot change target, action, scope or bounded expiry", () => {
  const now = 1_800_000_000_000;
  const expected = { action: "approve_client" as const, targetClientId: client.id, nowMs: now };
  const receipt = { protocol: "katosync-remote-mcp-review-v1", reviewId: grant.id,
    action: "approve_client", targetClient: client, allowedTools: ["devices.list", "device.status"], expiresAt: now + 90_000, grantExpiresAt: null };
  assert.ok(parseRemoteMcpPreparedReview(receipt, expected));
  for (const changed of [{ action: "revoke_client" }, { targetClient: { ...client, id: grant.id } },
    { allowedTools: ["remote.exec"] }, { expiresAt: now }, { expiresAt: now + 300_001 },
    { expiresAt: Number.NaN }, { reviewId: "server-secret-nonce" }, { grantExpiresAt: now + 29 * DAY }, { grantExpiresAt: undefined }])
    assert.equal(parseRemoteMcpPreparedReview({ ...receipt, ...changed }, expected), null);
});
test("native-only private fields are discarded from public receipts", () => {
  const sanitized = parseRemoteMcpOwnerSnapshot({ ...snapshot, targetClient: { ...client, token: "private" }, access_token: "must-not-propagate", nonce: "private", authChallengeId: grant.id });
  assert.ok(sanitized); assert.equal("access_token" in sanitized, false); assert.equal("nonce" in sanitized, false); assert.equal("token" in sanitized.targetClient, false);
  const receipt = parseRemoteMcpPreparedReview({ protocol: "katosync-remote-mcp-review-v1", reviewId: grant.id,
    action: "approve_client", targetClient: client, allowedTools: ["devices.list", "device.status"],
    expiresAt: 90_000, grantExpiresAt: null, nonce: "private", authChallengeId: grant.id },
  { action: "approve_client", targetClientId: client.id, nowMs: 1 });
  assert.ok(receipt); assert.equal("nonce" in receipt, false); assert.equal("authChallengeId" in receipt, false);
});
test("safe recovery categories never echo raw server diagnostics or OTP", () => {
  assert.equal(remoteMcpOwnerRecovery("REMOTE_MCP_OWNER_SESSION_CHANGED"), "changed");
  assert.equal(remoteMcpOwnerRecovery("REMOTE_MCP_OWNER_LOGIN_REQUIRED"), "login");
  assert.equal(remoteMcpOwnerRecovery("REMOTE_MCP_OWNER_MFA_REJECTED"), "mfa");
  assert.equal(remoteMcpOwnerRecovery("failure code=123456 token=private"), "unavailable");
});
test("Git status is an explicit reviewed scope and cannot appear during a two-scope approval", () => {
  const allowedTools = ["devices.list", "device.status", "git.status"];
  const parsed = parseRemoteMcpOwnerSnapshot({ ...snapshot, allowedTools });
  assert.deepEqual(parsed?.allowedTools, allowedTools);
  for (const bad of [[...allowedTools, "git.status"], [...allowedTools, "terminal.exec"], ["git.status"]])
    assert.equal(parseRemoteMcpOwnerSnapshot({ ...snapshot, allowedTools: bad }), null);
  const now = 1_800_000_000_000;
  const receipt = { protocol: "katosync-remote-mcp-review-v1", reviewId: grant.id,
    action: "approve_client", targetClient: client, allowedTools, expiresAt: now + 90_000, grantExpiresAt: null };
  const expected = { action: "approve_client" as const, targetClientId: client.id, nowMs: now };
  assert.equal(parseRemoteMcpPreparedReview(receipt, expected), null);
  assert.deepEqual(parseRemoteMcpPreparedReview(receipt, { ...expected, allowedTools })?.allowedTools, allowedTools);
  assert.equal(parseRemoteMcpPreparedReview({ ...receipt, allowedTools: ["devices.list", "device.status"] }, { ...expected, allowedTools }), null);
});
test("every level is exactly the list of scopes that the native part and the service know", () => {
  assert.deepEqual(REMOTE_MCP_LEVELS.map(level => remoteMcpScopes(level).length), [2, 3, 4, 5, 6]);
  assert.deepEqual(remoteMcpScopes("write"), ["devices.list", "device.status", "git.status", "project.read", "project.run", "project.write"]);
  const native = readFileSync(new URL("../src-tauri/src/remote_mcp_owner_review.rs", import.meta.url), "utf8");
  const list = (name: string) => [...native.match(new RegExp(`const ${name}: \\[&str; \\d\\] = \\[([^\\]]*)\\]`))![1].matchAll(/"([^"]+)"/g)].map(match => match[1]);
  assert.deepEqual(list("SCOPES"), remoteMcpScopes("write"));
  assert.equal(remoteMcpLevel(list("WITH_TERMINAL")), "git");
  assert.match(native, /const RENEWAL_DAYS: i64 = 29;/);
  for (const level of REMOTE_MCP_LEVELS) {
    const scopes = remoteMcpScopes(level);
    assert.equal(remoteMcpLevel([...scopes].reverse()), level);
    assert.equal(isRemoteMcpScope([...scopes, "project.delete"]), false);
    assert.equal(isRemoteMcpScope([...scopes.slice(1), scopes[1]]), false);
    assert.equal(remoteMcpScopeText(scopes), `remoteMcp.level.${level}.scope`);
    assert.ok(de[remoteMcpScopeText(scopes)], level); assert.ok(de[`remoteMcp.level.${level}`], level);
  }
  assert.equal(remoteMcpScopeText(list("WITH_TERMINAL")), "remoteMcp.owner.profileScope");
  for (const unknown of [null, "status", [], ["devices.list"], ["devices.list", "device.status", "project.read"], [...remoteMcpScopes("read"), "terminal.run_profile"]])
    assert.equal(remoteMcpLevel(unknown), null);
});
test("a renewal is accepted only for the asked level and the agreed 29 days", () => {
  const now = 1_800_000_000_000, end = now + 29 * DAY;
  const receipt = { protocol: "katosync-remote-mcp-review-v1", reviewId: grant.id, action: "renew_client", targetClient: client,
    allowedTools: remoteMcpScopes("read"), expiresAt: now + 90_000, grantExpiresAt: end };
  const expected = { action: "renew_client" as const, targetClientId: client.id, nowMs: now, allowedTools: remoteMcpScopes("read") };
  assert.equal(parseRemoteMcpPreparedReview(receipt, expected)?.grantExpiresAt, end);
  assert.ok(parseRemoteMcpPreparedReview({ ...receipt, grantExpiresAt: end - DAY }, expected));
  for (const changed of [{ grantExpiresAt: null }, { grantExpiresAt: end + DAY + 1 }, { grantExpiresAt: end - DAY - 1 }, { grantExpiresAt: "2027-01-25" },
    { allowedTools: remoteMcpScopes("git") }, { allowedTools: remoteMcpScopes("run") }, { action: "approve_client" }])
    assert.equal(parseRemoteMcpPreparedReview({ ...receipt, ...changed }, expected), null, JSON.stringify(changed));
  for (const action of ["approve_client", "revoke_client"] as const)
    assert.equal(parseRemoteMcpPreparedReview({ ...receipt, action }, { ...expected, action }), null);
});
test("only an approved client can be renewed, also after its end", () => {
  const approved = { ...snapshot, clientGrant: { ...grant, status: "approved" }, canApprove: false, canRevoke: true, canRenew: true };
  assert.equal(parseRemoteMcpOwnerSnapshot(approved)?.canRenew, true);
  assert.equal(parseRemoteMcpOwnerSnapshot({ ...approved, canRevoke: false })?.canRenew, true);
  assert.deepEqual(parseRemoteMcpOwnerSnapshot({ ...approved, offeredLevels: ["status"] })?.offeredLevels, ["status"]);
  assert.equal(parseRemoteMcpOwnerSnapshot({ ...approved, clientGrant: { ...grant, status: "pending" }, canRevoke: false }), null);
  assert.equal(parseRemoteMcpOwnerSnapshot({ ...approved, clientGrant: null, canRevoke: false }), null);
});
test("the end of an approval is a date, on its last day with the time, and is announced five days ahead", () => {
  const end = "2027-01-24T12:00:00.000Z", at = Date.parse(end);
  assert.match(remoteMcpEnd(end, at - 3 * DAY, "de"), /^24\.01\.2027$/);
  assert.match(remoteMcpEnd(at, at - 3_600_000, "de"), /^24\.01\.2027, \d\d:00$/);
  assert.equal(remoteMcpEndsSoon(end, at - 5 * DAY), false);
  assert.equal(remoteMcpEndsSoon(end, at - 5 * DAY + 1), true);
  assert.equal(remoteMcpEndsSoon(end, at + DAY), true);
});
test("a reminder comes only for an approval that ends about now and can be renewed", async () => {
  const now = Date.parse("2027-01-10T12:00:00Z"), second = { id: "44444444-4444-4444-8444-444444444444", name: "Claude KatoSync" };
  const asked: unknown[] = [];
  const due = (first: object, renewable = true, answers = client.id) => remoteMcpRenewalsDue(async (command, args) => {
    asked.push([command, args]);
    const end = (days: number) => new Date(now + days * DAY).toISOString();
    if (command === "remote_mcp_owner_clients") return { protocol: "katosync-remote-mcp-clients-v1", clients: [
      { ...client, available: true, grant: { status: "approved", expiresAt: end(4), ...first } },
      { ...second, available: true, grant: { status: "approved", expiresAt: end(20) } },
      { id: grant.id, name: null, available: false, grant: null }] };
    return { ...snapshot, targetClient: { ...client, id: answers }, clientGrant: { ...grant, status: "approved" },
      canApprove: false, canRevoke: true, canRenew: renewable };
  }, now);
  const at = (days: number) => ({ expiresAt: new Date(now + days * DAY).toISOString() });
  assert.deepEqual(await due({}), [{ id: client.id, name: "ChatGPT", ...at(4) }]);
  // The approval of the second client lasts long enough, so nobody asks for its details.
  assert.deepEqual(asked, [["remote_mcp_owner_clients", undefined], ["remote_mcp_owner_snapshot", { clientId: client.id }]]);
  assert.equal((await due(at(-4))).length, 1);
  for (const nothing of [due(at(5)), due(at(-5)), due({ status: "pending" }), due({}, false), due({}, true, second.id)])
    assert.deepEqual(await nothing, []);
  await assert.rejects(remoteMcpRenewalsDue(async () => ({ clients: [] }), now));
});
test("the client list keeps the service order and shows no detail of an unavailable client", () => {
  const listed = { ...client, available: true, grant: { status: "approved", expiresAt: "2026-12-01T00:00:00Z", id: grant.id } };
  const second = { id: grant.id, name: "KatoSync Claude", available: true, grant: null };
  const missing = { id: "44444444-4444-4444-8444-444444444444", name: null, available: false, grant: null };
  const list = (...clients: unknown[]) => parseRemoteMcpClients({ protocol: "katosync-remote-mcp-clients-v1", clients });
  assert.deepEqual(list({ ...listed, token: "private" }, second, missing), [
    { ...client, available: true, grant: { status: "approved", expiresAt: "2026-12-01T00:00:00Z" } }, second, missing]);
  assert.equal(list(), null);
  assert.equal(parseRemoteMcpClients({ protocol: "katosync-remote-mcp-owner-v1", clients: [listed] }), null);
  for (const bad of [{ id: "not-a-client" }, { name: null }, { name: " " }, { available: "yes" }, { available: false },
    { grant: { status: "revoked", expiresAt: "2026-12-01T00:00:00Z" } }, { grant: { status: "approved", expiresAt: "soon" } }])
    assert.equal(list({ ...listed, ...bad }), null, JSON.stringify(bad));
  assert.equal(list(listed, { ...second, id: client.id }), null);
  assert.equal(list({ ...missing, name: "Client" }), null);
});
test("a short client name is used only while it is unambiguous", () => {
  assert.equal(remoteMcpClientLabel("KatoSync ChatGPT Beta"), "ChatGPT");
  assert.equal(remoteMcpClientLabel("KatoSync Claude", ["KatoSync ChatGPT Beta", "KatoSync Claude", null]), "Claude");
  assert.equal(remoteMcpClientLabel("Claude A", ["Claude A", "Claude B"]), "Claude A");
  assert.equal(remoteMcpClientLabel("Werkstatt"), "Werkstatt");
});
test("every native call for one client names that client on both sides", () => {
  const components = new URL("../src/components/", import.meta.url);
  const panels = readdirSync(components).filter(name => name.startsWith("RemoteMcp"))
    .map(name => readFileSync(new URL(name, components), "utf8")).join("\n");
  const native = readFileSync(new URL("../src-tauri/src/lib.rs", import.meta.url), "utf8");
  for (const command of ["owner_snapshot", "owner_request_client", "owner_prepare_decision", "owner_device_snapshot",
    "owner_prepare_device_decision", "relay_status", "relay_start", "relay_stop", "terminal_prepare"]) {
    const calls = panels.split(`"remote_mcp_${command}"`).slice(1);
    assert.ok(calls.length > 0, command);
    for (const call of calls) assert.match(call, /^,\s*\{\s*clientId\b/, command);
    assert.match(native, new RegExp(`fn remote_mcp_${command}\\(\\s*client_id: `), command);
  }
});

test("MFA setup requires a loaded status with no confirmed factors", () => {
  assert.equal(needsRemoteMcpEnrollment(null), false);
  assert.equal(needsRemoteMcpEnrollment({ factors: [] }), true);
  assert.equal(needsRemoteMcpEnrollment({ factors: [{ id: "fixture", friendlyName: "Desktop" }] }), false);
});
