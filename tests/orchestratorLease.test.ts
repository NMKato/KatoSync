// Created by NMKato Solutions
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import test from "node:test";

const SCRIPT = join(import.meta.dirname, "..", "scripts", "katosync-orchestrator-lease.py");
// Windows commonly exposes the installed interpreter as python.exe.
const candidates = process.platform === "win32" ? ["python", "python3"] : ["python3"];
const python = candidates.find(command => {
  const probe = spawnSync(command, ["--version"], { encoding: "utf8", timeout: 5000 });
  return probe.status === 0 && /^Python 3\./.test((probe.stdout || probe.stderr).trim());
});
const skip = python ? false : "Python 3 not available";
const pythonEnv = { ...process.env, PYTHONDONTWRITEBYTECODE: "1" };
const LOAD_MODULE = [
  "import importlib.util, pathlib, sys, time",
  "sys.dont_write_bytecode = True",
  "spec = importlib.util.spec_from_file_location('orchestrator_lease', sys.argv[1])",
  "lease = importlib.util.module_from_spec(spec)",
  "spec.loader.exec_module(lease)",
].join("\n");

function lease(root: string, ...args: string[]) {
  // Strukturierter Aufruf: Executable + getrennte Argumente, keine Shell.
  return spawnSync(python!, [SCRIPT, "--control-root", root, ...args], { encoding: "utf8", env: pythonEnv, timeout: 10000 });
}

function leaseAt(root: string, at: string, ...args: string[]) {
  // Nur die Testprozess-Uhr ersetzen; keine Sleep-/Zeitmanipulation am Host.
  return spawnSync(python!, [
    "-c", LOAD_MODULE + "\nlease.now = lambda: lease.parse(sys.argv[2])\nlease.main(sys.argv[3:])",
    SCRIPT, at, "--control-root", root, ...args,
  ], { encoding: "utf8", env: pythonEnv, timeout: 10000 });
}

function setup() {
  const root = mkdtempSync(join(tmpdir(), "katosync-lease-"));
  mkdirSync(join(root, "rdc-fallback"));
  writeFileSync(
    join(root, "rdc-fallback", "1-job.json"),
    JSON.stringify({ id: "1-job", name: "job", status: "waiting", reason: "codex_usage_limit", providerStates: [{ provider: "codex", state: "quota_limited" }] })
  );
  return root;
}

const itemPath = (root: string) => join(root, "rdc-fallback", "1-job.json");
const item = (root: string) => JSON.parse(readFileSync(itemPath(root), "utf8"));
const remote = (root: string) => JSON.parse(readFileSync(join(root, "remote-orchestrator.json"), "utf8"));
const snapshot = (root: string) => [itemPath(root), join(root, "remote-orchestrator.json")].map(path => readFileSync(path, "utf8"));
const T0 = "2026-01-01T12:00:00+00:00";
const EXPIRY = "2026-01-01T12:00:30+00:00";

function claim(root: string, session = "rdc-1", at = T0) {
  const result = leaseAt(root, at, "claim", "--session", session, "--item", "1-job", "--lease-seconds", "30");
  assert.equal(result.status, 0, result.stderr);
  const receipt = JSON.parse(result.stdout);
  assert.match(receipt.leaseAttemptId, /^[0-9a-f]{32}$/);
  assert.equal(receipt.itemId, "1-job");
  assert.equal(receipt.sessionId, session);
  assert.equal(receipt.leaseAttemptId, item(root).leaseAttemptId);
  assert.equal(receipt.leaseExpiresAt, item(root).leaseExpiresAt);
  return receipt;
}

test("orchestrator heartbeat writes a bounded 0600 lease that reports attached", { skip }, () => {
  const root = setup();
  try {
    const beat = lease(root, "heartbeat", "--session", "rdc-1", "--lease-seconds", "99999", "--device", "studio");
    assert.equal(beat.status, 0, beat.stderr);
    const file = join(root, "remote-orchestrator.json");
    const data = remote(root);
    assert.equal(data.schemaVersion, 1);
    assert.equal(data.leaseSeconds, 1800);
    assert.equal(data.transport.kind, "rdc");
    const lockFile = join(root, ".orchestrator-lease.lock");
    const lockInode = statSync(lockFile).ino;
    // Windows does not expose POSIX permission semantics.
    if (process.platform !== "win32") {
      assert.equal(statSync(file).mode & 0o777, 0o600);
      assert.equal(statSync(lockFile).mode & 0o777, 0o600);
    }
    assert.equal(lease(root, "status").stdout.trim(), "attached");
    assert.equal(lease(root, "detach", "--session", "rdc-1").status, 0);
    const detached = remote(root);
    assert.equal(detached.state, "detached");
    assert.equal(detached.jobId, undefined);
    assert.equal(detached.transport, undefined, "detaching must clear RDC liveness");
    assert.equal(lease(root, "status").stdout.trim(), "detached");
    assert.equal(statSync(lockFile).ino, lockInode, "lock file must not be unlinked/replaced");
    assert.notEqual(lease(root, "heartbeat", "--session", "../escape").status, 0);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("claim receipt binds release to owner and attempt without rejected writes", { skip }, () => {
  const root = setup();
  try {
    const receipt = claim(root);
    assert.equal(item(root).status, "orchestrator_active");
    assert.equal(item(root).leaseOwner, "rdc-1");
    assert.equal(leaseAt(root, T0, "status").stdout.trim(), "working");
    const before = snapshot(root);
    assert.notEqual(leaseAt(root, T0, "claim", "--session", "rdc-2", "--item", "1-job").status, 0);
    for (const [session, attempt] of [
      ["rdc-1", undefined],
      ["rdc-1", "0".repeat(32)],
      ["rdc-2", receipt.leaseAttemptId],
    ]) {
      const flags = attempt ? ["--attempt", attempt] : [];
      const denied = leaseAt(root, T0, "release", "--session", session!, "--item", "1-job", "--status", "completed", ...flags);
      assert.equal(denied.status, 8, denied.stderr);
      assert.deepEqual(snapshot(root), before);
    }
    const done = leaseAt(root, T0, "release", "--session", "rdc-1", "--item", "1-job", "--attempt", receipt.leaseAttemptId, "--status", "completed");
    assert.equal(done.status, 0, done.stderr);
    assert.equal(item(root).status, "completed");
    assert.equal(item(root).leaseOwner, undefined);
    assert.equal(item(root).leaseAttemptId, undefined);
    assert.equal(item(root).leaseExpiresAt, undefined);
    assert.equal(leaseAt(root, T0, "status").stdout.trim(), "attached");
    const finished = snapshot(root);
    assert.equal(leaseAt(root, T0, "release", "--session", "rdc-1", "--item", "1-job", "--attempt", receipt.leaseAttemptId, "--status", "completed").status, 8);
    assert.deepEqual(snapshot(root), finished, "replay must not change a terminal item");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("claim refuses while the provider health scheduler is resuming the same job", { skip }, () => {
  const root = setup();
  try {
    writeFileSync(join(root, "provider-health.log"), "2026-10-04T12:00:00+02:00 RESUME name=job branch=feat/x\n");
    const blocked = lease(root, "claim", "--session", "rdc-1", "--item", "1-job");
    assert.equal(blocked.status, 6, blocked.stderr);
    assert.equal(item(root).status, "waiting");
    writeFileSync(join(root, "provider-health.log"), "2026-10-04T12:00:00+02:00 RESUME name=job branch=feat/x\n2026-10-04T12:30:00+02:00 RESUME_DONE name=job exit=75\n");
    assert.equal(lease(root, "claim", "--session", "rdc-1", "--item", "1-job").status, 0);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

for (const [at, expected] of [
  ["2026-01-01T12:00:29.999999+00:00", 0],
  [EXPIRY, 8],
  ["2026-01-01T12:00:30.000001+00:00", 8],
] as const) {
  test("normal release validates expiry at " + at, { skip }, () => {
    const root = setup();
    try {
      const receipt = claim(root);
      const before = snapshot(root);
      const result = leaseAt(root, at, "release", "--session", "rdc-1", "--item", "1-job", "--attempt", receipt.leaseAttemptId, "--status", "completed");
      assert.equal(result.status, expected, result.stderr);
      if (expected !== 0) assert.deepEqual(snapshot(root), before);
      else assert.equal(item(root).status, "completed");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
}

test("expiry recovery only returns waiting and never refreshes the old owner", { skip }, () => {
  for (const recoverySession of ["supervisor-new", "rdc-1"]) {
    const root = setup();
    try {
      const receipt = claim(root);
      const before = snapshot(root);
      const base = ["release", "--session", recoverySession, "--item", "1-job", "--if-expired"];
      assert.equal(leaseAt(root, T0, ...base, "--status", "waiting", "--attempt", receipt.leaseAttemptId).status, 8);
      for (const status of ["completed", "failed"]) {
        assert.equal(leaseAt(root, EXPIRY, ...base, "--status", status).status, 8);
        assert.deepEqual(snapshot(root), before);
      }
      const recovered = leaseAt(root, EXPIRY, ...base, "--status", "waiting");
      assert.equal(recovered.status, 0, recovered.stderr);
      const waiting = item(root);
      assert.equal(waiting.status, "waiting");
      assert.equal(waiting.leaseOwner, undefined);
      assert.equal(waiting.leaseAttemptId, undefined);
      assert.equal(waiting.leaseExpiresAt, undefined);
      assert.equal(waiting.completedAt, undefined);
      assert.equal(waiting.failedAt, undefined);
      const detached = remote(root);
      assert.equal(detached.state, "detached");
      assert.equal(detached.jobId, undefined);
      assert.equal(detached.transport, undefined);
      assert.equal(detached.heartbeatAt, JSON.parse(before[1]!).heartbeatAt);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  }
});

test("late attempt cannot release a replacement claim from the same session (ABA)", { skip }, () => {
  const root = setup();
  try {
    const first = claim(root);
    assert.equal(leaseAt(root, EXPIRY, "release", "--session", "supervisor", "--item", "1-job", "--if-expired").status, 0);
    const second = claim(root, "rdc-1", EXPIRY);
    assert.notEqual(first.leaseAttemptId, second.leaseAttemptId);
    const before = snapshot(root);
    for (const status of ["completed", "failed", "waiting"]) {
      const late = leaseAt(root, EXPIRY, "release", "--session", "rdc-1", "--item", "1-job", "--attempt", first.leaseAttemptId, "--status", status);
      assert.equal(late.status, 8, late.stderr);
      assert.deepEqual(snapshot(root), before);
    }
    assert.equal(leaseAt(root, EXPIRY, "release", "--session", "rdc-1", "--item", "1-job", "--attempt", second.leaseAttemptId, "--status", "completed").status, 0);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("tokenless legacy claim cannot be adopted and only expired recovery allows a fresh claim", { skip }, () => {
  const root = setup();
  try {
    const receipt = claim(root);
    const legacy = item(root);
    delete legacy.leaseAttemptId;
    writeFileSync(itemPath(root), JSON.stringify(legacy));
    const before = snapshot(root);
    for (const flags of [[], ["--attempt", receipt.leaseAttemptId]]) {
      const denied = leaseAt(root, T0, "release", "--session", "rdc-1", "--item", "1-job", "--status", "completed", ...flags);
      assert.equal(denied.status, 8, denied.stderr);
      assert.deepEqual(snapshot(root), before);
    }
    assert.equal(leaseAt(root, T0, "release", "--session", "rdc-1", "--item", "1-job", "--if-expired").status, 8);
    assert.deepEqual(snapshot(root), before);
    assert.equal(leaseAt(root, EXPIRY, "release", "--session", "supervisor", "--item", "1-job", "--if-expired").status, 0);
    assert.equal(item(root).leaseAttemptId, undefined, "recovery must not invent an attempt");
    const fresh = claim(root, "rdc-1", EXPIRY);
    assert.notEqual(fresh.leaseAttemptId, receipt.leaseAttemptId);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("missing or malformed expiry never becomes permission to complete or reclaim", { skip }, () => {
  for (const expiry of [undefined, "invalid-date"]) {
    const root = setup();
    try {
      const receipt = claim(root);
      const malformed = item(root);
      if (expiry === undefined) delete malformed.leaseExpiresAt;
      else malformed.leaseExpiresAt = expiry;
      writeFileSync(itemPath(root), JSON.stringify(malformed));
      const before = snapshot(root);
      for (const flags of [
        ["--attempt", receipt.leaseAttemptId, "--status", "completed"],
        ["--if-expired", "--status", "waiting"],
      ]) {
        const denied = leaseAt(root, EXPIRY, "release", "--session", "rdc-1", "--item", "1-job", ...flags);
        assert.equal(denied.status, 8, denied.stderr);
        assert.deepEqual(snapshot(root), before);
      }
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  }
});

function startPython(source: string, args: string[]) {
  const child = spawn(python!, ["-c", LOAD_MODULE + "\n" + source, SCRIPT, ...args], { env: pythonEnv, stdio: ["ignore", "pipe", "pipe"] });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", chunk => { stdout += chunk; });
  child.stderr.on("data", chunk => { stderr += chunk; });
  const done = new Promise<{ code: number | null; stdout: string; stderr: string }>((resolve, reject) => {
    child.once("error", reject);
    child.once("close", code => resolve({ code, stdout, stderr }));
  });
  return { child, done };
}

async function waitForMarker(path: string, done: ReturnType<typeof startPython>["done"]) {
  const deadline = Date.now() + 5000;
  while (!existsSync(path)) {
    const ended = await Promise.race([done, delay(10).then(() => null)]);
    assert.equal(ended, null, "fixture exited before marker: " + JSON.stringify(ended));
    assert.ok(Date.now() < deadline, "timed out waiting for fixture marker");
  }
}

test("cooperative RMW lock prevents concurrent claims from reading the same waiting item", { skip, timeout: 15000 }, async () => {
  const root = setup();
  const ready = join(root, "first-ready");
  const release = join(root, "allow-first-write");
  const waiting = join(root, "second-waits-for-lock");
  const read = join(root, "second-read-item");
  const processes: ReturnType<typeof startPython>[] = [];
  try {
    const first = startPython([
      "write = lease.write_json",
      "def paused_write(path, data):",
      "    if path.name == '1-job.json':",
      "        pathlib.Path(sys.argv[3]).write_text('ready')",
      "        deadline = time.monotonic() + 10",
      "        while not pathlib.Path(sys.argv[4]).exists():",
      "            if time.monotonic() >= deadline: raise RuntimeError('fixture release timeout')",
      "            time.sleep(0.01)",
      "    write(path, data)",
      "lease.write_json = paused_write",
      "lease.main(['--control-root', sys.argv[2], 'claim', '--session', 'rdc-1', '--item', '1-job'])",
    ].join("\n"), [root, ready, release]);
    processes.push(first);
    await waitForMarker(ready, first.done);

    const second = startPython([
      "sleep = lease.time.sleep",
      "find = lease.find_item",
      "def observed_wait(seconds):",
      "    pathlib.Path(sys.argv[3]).write_text('waiting')",
      "    sleep(seconds)",
      "def observed_read(root, item_id):",
      "    pathlib.Path(sys.argv[4]).write_text('read')",
      "    return find(root, item_id)",
      "lease.time.sleep = observed_wait",
      "lease.find_item = observed_read",
      "lease.main(['--control-root', sys.argv[2], 'claim', '--session', 'rdc-2', '--item', '1-job'])",
    ].join("\n"), [root, waiting, read]);
    processes.push(second);
    await waitForMarker(waiting, second.done);
    assert.equal(existsSync(read), false, "contender must not read before acquiring the lock");
    assert.equal(item(root).status, "waiting");
    writeFileSync(release, "continue");
    const one = await first.done;
    const two = await second.done;
    assert.equal(one.code, 0, one.stderr);
    assert.equal(two.code, 5, two.stderr);
    assert.equal(existsSync(read), true);
    assert.equal(item(root).leaseOwner, "rdc-1");
    assert.equal(item(root).leaseAttemptId, JSON.parse(one.stdout).leaseAttemptId);
    assert.equal(remote(root).sessionId, "rdc-1");
  } finally {
    writeFileSync(release, "continue");
    for (const process of processes) {
      if (process.child.exitCode === null) process.child.kill();
    }
    await Promise.allSettled(processes.map(process => process.done));
    rmSync(root, { recursive: true, force: true });
  }
});
