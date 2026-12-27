// Created by NMKato Solutions
// Production components, synthetic IPC and password; all external requests blocked.
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { resolve, join } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { chromium } from "playwright";

const root = fileURLToPath(new URL("../", import.meta.url));
const output = resolve(process.argv[2] || join(tmpdir(), "katosync-account-session-" + Date.now()));
await mkdir(output, { recursive: true });
await build({
  absWorkingDir: root, entryPoints: ["tests/fixtures/accountSessionRecoveryUi.tsx"],
  bundle: true, outfile: join(output, "bundle.js"), platform: "browser", format: "iife", jsx: "automatic",
  // Synthetic-only feature exposure. No native provider or account service is mounted.
  define: { "process.env.NODE_ENV": '"development"', "import.meta.env": '{"VITE_KATOOS_AUTH_QA":"1"}' },
  logLevel: "warning",
});
await writeFile(join(output, "index.html"),
  '<!doctype html><html lang="de"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">' +
  '<title>Isolated account session recovery QA</title><link rel="stylesheet" href="/bundle.css">' +
  '<style>body{min-width:0!important;height:auto;min-height:100vh;overflow:auto}' +
  '.qa-session-wrap{width:min(1120px,100%);box-sizing:border-box;display:grid;gap:16px;margin:20px auto;padding:0 18px 26px}' +
  '</style></head><body><div id="root"></div><script src="/bundle.js"></script></body></html>');
const files = new Map(await Promise.all([
  ["/", "index.html", "text/html"], ["/bundle.js", "bundle.js", "text/javascript"], ["/bundle.css", "bundle.css", "text/css"],
].map(async ([path, file, type]) => [path, { body: await readFile(join(output, file)), type }])));
const server = createServer((request, response) => {
  const path = new URL(request.url || "/", "http://127.0.0.1").pathname;
  if (path === "/favicon.ico") { response.writeHead(204); response.end(); return; }
  const file = files.get(path);
  if (!file) { response.writeHead(404); response.end(); return; }
  response.writeHead(200, { "Content-Type": file.type, "Cache-Control": "no-store" }); response.end(file.body);
});
await new Promise((ok, reject) => { server.once("error", reject); server.listen(0, "127.0.0.1", ok); });
const origin = "http://127.0.0.1:" + server.address().port;
const localChrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const executablePath = process.env.KATOSYNC_QA_CHROME || (existsSync(localChrome) ? localChrome : undefined);
let browser;
const errors = [], external = [], records = [];
try {
  browser = await chromium.launch({ headless: true, ...(executablePath ? { executablePath } : {}) });
  const page = await browser.newPage({ viewport: { width: 1240, height: 900 }, deviceScaleFactor: 1 });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/*", route => {
    if (route.request().url().startsWith(origin + "/")) return route.continue();
    external.push(route.request().url()); return route.abort();
  });
  page.on("pageerror", error => errors.push(String(error)));
  page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
  for (const scene of [
    { name: "desktop-dark", theme: "dark", width: 1240, height: 900 },
    { name: "compact-light", theme: "light", width: 1040, height: 720 },
  ]) {
    await page.setViewportSize({ width: scene.width, height: scene.height });
    await page.goto(origin + "/?theme=" + scene.theme);
    const login = page.getByRole("button", { name: "Konto anmelden", exact: true });
    await login.waitFor();
    assert.ok(!(await login.getAttribute("class") || "").split(/\s+/).includes("is-done"),
      "a remembered profile without verified network state is not signed in");
    assert.equal(await page.getByRole("progressbar").getAttribute("aria-valuenow"), "0",
      "a cached profile does not complete the account onboarding step");
    assert.equal(await page.locator("#ks40-account-session").count(), 0, "navigation target initially unmounted");
    assert.deepEqual(await page.evaluate(() => window.__sessionRecoveryQa.calls), []);
    await login.focus(); await page.keyboard.press("Enter");
    const card = page.locator("#ks40-account-session");
    await card.waitFor();
    const password = card.locator('input[type="password"]'), email = card.locator('input[type="email"]');
    await page.waitForFunction(() => document.activeElement?.getAttribute("type") === "password");
    assert.equal(await card.getAttribute("open"), "", "CTA survives navigation/mount and expands the form");
    assert.equal(await email.inputValue(), "owner@example.invalid");
    assert.equal(await email.getAttribute("readonly"), "");
    assert.equal(await card.getByRole("button", { name: "Sitzung erneuern", exact: true }).isDisabled(), true);
    await password.fill("synthetic-only");
    await card.locator("summary").click();
    await page.waitForFunction(() => document.querySelector('#ks40-account-session input[type=password]')?.value === "");
    assert.equal(await password.inputValue(), "", "closing the form clears the password");
    assert.deepEqual(await page.evaluate(() => window.__sessionRecoveryQa.calls), [], "dismissal does not authenticate");
    await login.focus(); await page.keyboard.press("Enter");
    await page.waitForFunction(() => document.activeElement?.getAttribute("type") === "password");
    await password.fill("synthetic-only"); await password.press("Enter");
    await page.waitForFunction(() => window.__sessionRecoveryQa.calls.length === 1);
    assert.equal(await password.inputValue(), "", "password clears before the response");
    assert.equal(await password.isDisabled(), true);
    assert.equal(await card.getByRole("button", { name: "Sitzung wird geprüft …", exact: true }).isDisabled(), true);
    await card.locator("form").evaluate(form => form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    assert.equal(await page.evaluate(() => window.__sessionRecoveryQa.calls.length), 1, "pending submits are deduplicated");
    await page.evaluate(() => window.__sessionRecoveryQa.reject?.("Synthetic sensitive server detail"));
    await card.getByRole("alert").waitFor();
    assert.ok(!(await card.textContent()).includes("Synthetic sensitive"));
    assert.equal(await password.isDisabled(), false);
    await password.fill("synthetic-only"); await password.press("Enter");
    await page.waitForFunction(() => window.__sessionRecoveryQa.calls.length === 2);
    await page.evaluate(() => window.__sessionRecoveryQa.resolve?.({ loggedIn: true, email: "owner@example.invalid" }));
    await card.getByRole("status").waitFor();
    await page.waitForFunction(() => window.__sessionRecoveryQa.recovered === 1 && window.__sessionRecoveryQa.refreshed === 1);
    assert.equal(await password.inputValue(), "");
    const calls = await page.evaluate(() => window.__sessionRecoveryQa.calls);
    assert.ok(calls.every(call => call.command === "renew_katoos_qa_session" && call.email === "owner@example.invalid" && call.syntheticPassword));
    const box = await card.boundingBox();
    assert.ok(box.width > 0 && box.x >= 0);
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 3);
    assert.equal(overflow, false, "no horizontal overflow");
    const screenshot = join(output, scene.name + ".png");
    await page.screenshot({ path: screenshot, fullPage: true });
    // Replacement of the account surface must make a delayed success inert.
    await password.fill("synthetic-only"); await password.press("Enter");
    await page.waitForFunction(() => window.__sessionRecoveryQa.calls.length === 3);
    await page.getByTestId("account-switch").click();
    await page.waitForFunction(() => document.querySelector('#ks40-account-session input[type=email]')?.value === "new-owner@example.invalid");
    await page.evaluate(() => window.__sessionRecoveryQa.resolve?.({ loggedIn: true, email: "owner@example.invalid" }));
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve())));
    assert.equal(await page.evaluate(() => window.__sessionRecoveryQa.recovered), 1, "late old account cannot trigger refresh");
    assert.equal(await card.getByRole("status").count(), 0, "no stale success for a changed account");
    records.push({ ...scene, screenshot });
    console.log(JSON.stringify({ event: "PASS", scene: scene.name }));
  }
  assert.deepEqual(external, [], "no attempted external requests");
  assert.deepEqual(errors, [], "no browser or console errors");
  const result = { scenes: records, noExternalRequests: true, syntheticIpcOnly: true, strictMode: true };
  await writeFile(join(output, "result.json"), JSON.stringify(result, null, 2) + "\n");
  console.log(JSON.stringify({ event: "ACCOUNT_SESSION_RECOVERY_QA_PASS", ...result }));
} finally {
  await browser?.close();
  await new Promise(resolve => server.close(resolve));
}
