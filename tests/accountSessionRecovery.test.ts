// Created by NMKato Solutions
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { ohneLayout } from "./fixtures/rustLayout.ts";
import { createAccountSessionRecovery, type SessionRecoveryState } from "../src/lib/accountSessionRecovery.ts";
import { accountSessionRecoveryCopy } from "../src/lib/accountSessionRecoveryCopy.ts";

function harness(email = "owner@example.invalid", enabled = true) {
  const states: SessionRecoveryState[] = [];
  const requests: { command: string; args: { email: string; password: string }; resolve: (value: unknown) => void; reject: (error: unknown) => void }[] = [];
  const flow = createAccountSessionRecovery(email, enabled, (command, args) =>
    new Promise((resolve, reject) => requests.push({ command, args, resolve, reject })),
  state => states.push(state));
  return { flow, states, requests, current: () => states.at(-1) };
}

test("opening recovery does not authenticate, enroll, pair or grant anything", () => {
  const h = harness();
  assert.equal(h.requests.length, 0);
  assert.deepEqual(h.states, []);
});

test("explicit recovery uses only the same-account native command", async () => {
  const h = harness(" Owner@Example.Invalid ");
  const result = h.flow.renew("synthetic-password");
  assert.deepEqual(h.requests.map(r => [r.command, r.args]), [
    ["renew_katoos_qa_session", { email: "Owner@Example.Invalid", password: "synthetic-password" }],
  ]);
  assert.deepEqual(h.current(), { phase: "pending" });
  h.requests[0].resolve({ loggedIn: true, email: "owner@example.invalid" });
  assert.equal(await result, true);
  assert.deepEqual(h.current(), { phase: "success" });
});

test("a pending renewal cannot submit a second credential request", async () => {
  const h = harness(), first = h.flow.renew("synthetic-password");
  assert.equal(await h.flow.renew("second-password"), false);
  assert.equal(h.requests.length, 1);
  h.requests[0].resolve({ loggedIn: true, email: "owner@example.invalid" });
  assert.equal(await first, true);
});

for (const [email, enabled, password, reason] of [
  ["owner@example.invalid", false, "synthetic-password", "disabled"],
  ["", true, "synthetic-password", "missing"],
  ["owner@example.invalid", true, "", "rejected"],
] as const) {
  test("invalid recovery prerequisites make no native request: " + reason, async () => {
    const h = harness(email, enabled);
    assert.equal(await h.flow.renew(password), false);
    assert.equal(h.requests.length, 0);
    assert.deepEqual(h.current(), { phase: "error", reason });
  });
}

for (const [code, reason] of [
  ["KATOOS_QA_REAUTH_REJECTED", "rejected"],
  ["KATOOS_QA_REAUTH_ACCOUNT_MISMATCH", "changed"],
  ["KATOOS_SESSION_CHANGED", "changed"],
  ["KATOOS_QA_REAUTH_KEYCHAIN_FAILED", "keychain"],
  ["KATOOS_QA_REAUTH_NO_EXISTING_ACCOUNT", "missing"],
  ["KATOOS_QA_REAUTH_DISABLED", "disabled"],
  ["Synthetic raw credential detail must never reach UI", "unavailable"],
] as const) {
  test("native failure has a fixed public result: " + code, async () => {
    const h = harness(), result = h.flow.renew("synthetic-password");
    h.requests[0].reject(new Error(code));
    assert.equal(await result, false);
    assert.deepEqual(h.current(), { phase: "error", reason });
    assert.ok(!JSON.stringify(h.states).includes("synthetic-password"));
    assert.ok(!JSON.stringify(h.states).includes(code));
  });
}

test("a failed request can be retried and completes only on confirmed native success", async () => {
  const h = harness(), rejected = h.flow.renew("synthetic-wrong-password");
  h.requests[0].reject("KATOOS_QA_REAUTH_REJECTED");
  assert.equal(await rejected, false);
  const retry = h.flow.renew("synthetic-new-password");
  h.requests[1].resolve({ loggedIn: true, email: "owner@example.invalid" });
  assert.equal(await retry, true);
  assert.equal(h.requests.length, 2);
});

test("a different or unconfirmed account response cannot show success", async () => {
  for (const response of [null, {}, { loggedIn: false }, { loggedIn: true, email: "other@example.invalid" }]) {
    const h = harness(), result = h.flow.renew("synthetic-password");
    h.requests[0].resolve(response);
    assert.equal(await result, false);
    assert.deepEqual(h.current(), { phase: "error", reason: "changed" });
  }
});

test("an unmounted account surface cannot publish a late success or start another request", async () => {
  const old = harness(), result = old.flow.renew("synthetic-password");
  old.flow.dispose();
  const next = harness("new-owner@example.invalid"), nextResult = next.flow.renew("synthetic-new-password");
  next.requests[0].resolve({ loggedIn: true, email: "new-owner@example.invalid" });
  assert.equal(await nextResult, true);
  old.requests[0].resolve({ loggedIn: true, email: "owner@example.invalid" });
  assert.equal(await result, false);
  assert.deepEqual(old.states, [{ phase: "pending" }]);
  assert.equal(await old.flow.renew("unused-password"), false);
  assert.equal(old.requests.length, 1);
  assert.deepEqual(next.current(), { phase: "success" });
});

test("the mounted workspace exposes recovery without the retired MeshConnectionCard", () => {
  const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
  const manager = read("../src/components/ProviderManager.tsx");
  const card = read("../src/components/AccountSessionRecoveryCard.tsx");
  const overview = read("../src/components/AgentSyncOverview40.tsx");
  const vm = read("../src/viewmodels/useKatoSyncViewModel.ts");
  assert.match(manager, /VITE_KATOOS_AUTH_QA === "1" && vm.sessionStatus.loggedIn[\s\S]*?<AccountSessionRecoveryCard/);
  assert.match(manager, /onRecoverSession=\{import.meta.env.VITE_KATOOS_AUTH_QA === "1" \? vm.openAccountSessionRecovery/);
  assert.match(overview, /step.label === copy.login[\s\S]*?VITE_KATOOS_AUTH_QA === "1"[\s\S]*?vm.openAccountSessionRecovery\(\)/);
  assert.match(vm, /openAccountSessionRecovery = useCallback\(\(\) => \{\s*setActiveStep\("agentProviders"\);\s*setAccountRecoveryRequest/);
  assert.match(card, /setPassword\(""\);\s*if \(await recovery.current\?\.renew\(submittedPassword\)\)/);
  assert.match(card, /type="password" autoComplete="current-password"/);
  assert.match(card, /value=\{email\} readOnly/);
  assert.doesNotMatch(card, /logout_supabase|mesh_device_identity_prepare|localStorage|console\.|mfa|approve/i);
});

test("native recovery fences identity publication and both logout paths", () => {
  const native = readFileSync(new URL("../src-tauri/src/lib.rs", import.meta.url), "utf8");
  const auth = ohneLayout(readFileSync(new URL("../src-tauri/src/github_app_auth.rs", import.meta.url), "utf8"));
  const ensure = native.slice(native.indexOf("async fn ensure_supabase_access_token()"), native.indexOf("#[cfg(test)]", native.indexOf("async fn ensure_supabase_access_token()")));
  assert.ok(ensure.indexOf("supabase_session_transition_lock().lock().await") < ensure.indexOf("cached_supabase_access_token()"));
  const logout = native.slice(native.indexOf("async fn cloud_profile_logout("), native.indexOf("async fn load_remote_action_plans("));
  assert.ok(logout.indexOf("begin_native_owner_logout(generation)?") < logout.indexOf("wipe_local_account_data()"));
  assert.ok(logout.indexOf("supabase_session_transition_lock().lock().await") < logout.indexOf("wipe_local_account_data()"));
  assert.ok(logout.indexOf("SUPABASE_LOGOUT_PENDING.store(false") < logout.indexOf("wiped.map_err"));
  assert.match(auth, /remember_verified_identity\(uid, active_user\(\), crate::native_owner_publication_lock\(\), is_current\)/);
  assert.match(auth, /replace_rejected_supabase_access_token\(token.as_str\(\), generation\)/);
});

test("all displayed recovery states are translated in supported languages", () => {
  const expected = Object.keys(accountSessionRecoveryCopy("de")).sort();
  for (const language of ["de", "en", "es", "ru"]) {
    const copy = accountSessionRecoveryCopy(language);
    assert.deepEqual(Object.keys(copy).sort(), expected);
    assert.ok(Object.values(copy).every(text => typeof text === "string" && text.length > 0));
  }
});

test("account recovery navigation retains its request before the destination mounts", () => {
  const source = readFileSync(new URL("../src/viewmodels/useKatoSyncViewModel.ts", import.meta.url), "utf8");
  const start = source.indexOf("  const openAccountSessionRecovery = useCallback(");
  const end = source.indexOf("  }, []);", start) + "  }, []);".length;
  assert.ok(start >= 0 && end > start);
  const state = { activeStep: "agentDashboard", requestEpoch: 0 };
  const open = new Function("useCallback", "setActiveStep", "setAccountRecoveryRequest",
    source.slice(start, end) + "\nreturn openAccountSessionRecovery;")(
    (fn: () => void) => fn,
    (step: string) => { state.activeStep = step; },
    (update: (value: number) => number) => { state.requestEpoch = update(state.requestEpoch); },
  );
  open();
  assert.deepEqual(state, { activeStep: "agentProviders", requestEpoch: 1 });
  // The target receives the retained value when it mounts; repeat focus is a new intent.
  const destinationRequestOnMount = state.requestEpoch;
  assert.equal(destinationRequestOnMount, 1);
  open();
  assert.equal(state.requestEpoch, 2);
});
