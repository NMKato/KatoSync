// Created by NMKato Solutions
// Isolated production UI with synthetic IPC only. Never uses native credentials.
import React, { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { I18nProvider, useT } from "../../src/i18n";
import { AgentSyncOverview40 } from "../../src/components/AgentSyncOverview40";
import { AccountSessionRecoveryCard } from "../../src/components/AccountSessionRecoveryCard";
import { AccountDevicesCard } from "../../src/components/AccountDevicesCard";
import { AccountMeshContext, type AccountMeshModel } from "../../src/contexts/AccountMeshContext";
import type { useKatoSyncViewModel } from "../../src/viewmodels/useKatoSyncViewModel";
import "../../src/styles.css";
import "../../src/experiencePolish.css";
import "../../src/uxCockpit40.css";
import "../../src/uxFacelift4.css";

const qa = {
  calls: [] as { command: string; email: string; syntheticPassword: boolean }[],
  refreshed: 0,
  recovered: 0,
  resolve: null as null | ((result: unknown) => void),
  reject: null as null | ((reason: unknown) => void),
};
declare global { interface Window { __sessionRecoveryQa: typeof qa } }
window.__sessionRecoveryQa = qa;
(window as unknown as { __TAURI_INTERNALS__: unknown }).__TAURI_INTERNALS__ = {
  invoke(command: string, args: { email: string; password: string }) {
    if (command !== "renew_katoos_qa_session") throw Error("Unexpected synthetic IPC command");
    qa.calls.push({ command, email: args.email, syntheticPassword: args.password === "synthetic-only" });
    return new Promise((resolve, reject) => { qa.resolve = resolve; qa.reject = reject; });
  },
};
document.documentElement.dataset.theme = new URLSearchParams(location.search).get("theme") === "light" ? "light" : "dark";
function Scene() {
  const { setLang } = useT();
  const [page, setPage] = useState("dashboard");
  const [requestEpoch, setRequestEpoch] = useState(0);
  const [refreshEpoch, setRefreshEpoch] = useState(0);
  const [email, setEmail] = useState("owner@example.invalid");
  const [issue, setIssue] = useState<"account" | null>("account");
  useEffect(() => setLang("de"), [setLang]);
  const openAccountSessionRecovery = () => {
    setPage("agentProviders");
    setRequestEpoch(value => value + 1);
  };
  const vm = {
    sessionStatus: { loggedIn: true, email },
    providerStatuses: [],
    projects: { loaded: true, registry: { projects: [] } },
    openAccountSessionRecovery,
  } as unknown as ReturnType<typeof useKatoSyncViewModel>;
  const model = {
    network: null, runtime: null, approved: [], now: Date.now(),
    loading: false, busy: false, issue,
    pairing: { phase: "idle", session: null, proof: null, issue: null },
    refresh: async () => { qa.refreshed++; },
  } as unknown as AccountMeshModel;
  return <main className="qa-session-wrap">
    <p role="note">Synthetische Prüfung mit Testpasswort und simuliertem IPC.</p>
    <AccountMeshContext.Provider value={model}>
      {page === "agentProviders" ? <AccountSessionRecoveryCard key={email} email={email}
        requestEpoch={requestEpoch} needsRecovery={issue === "account"}
        onRecovered={() => { qa.recovered++; setIssue(null); setRefreshEpoch(value => value + 1); }} /> : null}
      <AgentSyncOverview40 vm={vm} onNavigate={setPage} section="guide" />
      {page === "agentProviders" ? <AccountDevicesCard refreshEpoch={refreshEpoch} onRecoverSession={openAccountSessionRecovery} /> : null}
    </AccountMeshContext.Provider>
    <button type="button" data-testid="account-switch" onClick={() => setEmail("new-owner@example.invalid")}>Synthetic account switch</button>
  </main>;
}
createRoot(document.getElementById("root")!).render(
  <StrictMode><I18nProvider><div className="app-shell mode-agentSync"
    style={{ display: "block", height: "auto", minHeight: "100vh", overflow: "visible" }}><Scene /></div></I18nProvider></StrictMode>
);
