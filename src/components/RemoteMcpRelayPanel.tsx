// Created by NMKato Solutions
import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { RemoteMcpCommands, RemoteMcpRunningCommands } from "./RemoteMcpCommands";
import { RemoteMcpTerminalPanel } from "./RemoteMcpTerminalPanel";
import type { RemoteMcpOwnerSnapshot } from "../lib/remoteMcpOwnerReview";
import { useT, type TKey } from "../i18n";
import { isRemoteMcpRelayLive, parseRemoteMcpRelaySnapshot, remoteMcpRelayActive, remoteMcpRelayStale, parseRemoteMcpProjectOptions,
  REMOTE_MCP_MAX_PROJECTS, type RemoteMcpReading, type RemoteMcpRelaySnapshot, type RemoteMcpProjectOption } from "../lib/remoteMcpRelayState";

async function bounded<T>(operation: Promise<T>): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try { return await Promise.race([operation, new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error("native_timeout")), 8_000);
  })]); } finally { if (timer !== undefined) clearTimeout(timer); }
}

/** What chats asked this device, so that reading never happens unseen. */
function RemoteMcpReadings({ readings }: { readings: RemoteMcpReading[] }) {
  const { t, lang } = useT();
  const time = new Intl.DateTimeFormat(lang, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
  const day = new Intl.DateTimeFormat(lang, { day: "2-digit", month: "2-digit" }), today = day.format(Date.now());
  return <section className="remote-mcp-readings" aria-label={t("remoteMcp.reading.title")}>
    <strong>{t("remoteMcp.reading.title")}</strong>
    <ol tabIndex={0}>{readings.map((reading, index) => <li key={`${readings.length - index}-${reading.at}`}>
      <time dateTime={new Date(reading.at).toISOString()}>{day.format(reading.at) === today ? "" : `${day.format(reading.at)} `}{time.format(reading.at)}</time>
      <span title={reading.subject}>{t(`remoteMcp.reading.${reading.tool}`)}{reading.subject ? <code>{reading.subject}</code> : null}</span>
      <small title={reading.projectId} data-refused={reading.errorCode !== null}>{reading.errorCode === null ? reading.projectId :
        t(reading.errorCode === "PATH_PROTECTED" ? "remoteMcp.reading.protected" : "remoteMcp.reading.failed")}</small>
    </li>)}</ol>
  </section>;
}

export function RemoteMcpRelayPanel({ clientId, clientName, approved, canStart, refreshEpoch, allowGitStatus, allowProjectRead, allowProjectRun, allowTerminalProfiles, factors, onTerminalBusy, canReviewTerminal }: {
  /** Without a client the panel shows whether any connection is running and can end all of them. */
  clientId: string | null; clientName: string; approved: boolean; canStart: boolean; refreshEpoch: number;
  allowGitStatus: boolean; allowProjectRead: boolean; allowProjectRun: boolean; allowTerminalProfiles: boolean;
  factors: RemoteMcpOwnerSnapshot["factors"]; onTerminalBusy: (busy: boolean) => void; canReviewTerminal: boolean;
}) {
  const { t } = useT();
  const [snapshot, setSnapshot] = useState<RemoteMcpRelaySnapshot | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [busy, setBusy] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [now, setNow] = useState(Date.now());
  const [projects, setProjects] = useState<RemoteMcpProjectOption[]>([]);
  const [changedSelection, setChangedSelection] = useState<string[] | null>(null);
  const [remember, setRemember] = useState(true);
  const [enableTerminalProfiles, setEnableTerminalProfiles] = useState(false);
  const [projectsUnavailable, setProjectsUnavailable] = useState(false);
  const generation = useRef(0);
  const mounted = useRef(false);
  const pending = useRef(false);
  const accept = (raw: unknown, operation: number) => {
    if (!mounted.current || operation !== generation.current) return;
    const observed = parseRemoteMcpRelaySnapshot(raw);
    if (!observed) throw new Error("invalid_presence_receipt");
    // The display clock must not lag behind the receipt, or a fresh connection looks lost.
    const readAt = Date.now(); setNow(readAt);
    setSnapshot(observed.state === "connected" && !isRemoteMcpRelayLive(observed, readAt)
      ? remoteMcpRelayStale(observed) : observed);
    setUnavailable(false);
  };
  const fail = (operation: number) => {
    if (!mounted.current || operation !== generation.current) return;
    setSnapshot(null); setUnavailable(true);
  };
  useEffect(() => {
    mounted.current = true; generation.current++; pending.current = false;
    setBusy(false); setStopping(false); setSnapshot(null); setUnavailable(false);
    let active = true; let timer: ReturnType<typeof setTimeout> | undefined;
    const poll = async () => {
      if (!active || !window.__TAURI_INTERNALS__) return;
      const operation = generation.current;
      if (!pending.current) {
        try { accept(await bounded(invoke("remote_mcp_relay_status", { clientId })), operation); }
        catch { fail(operation); }
      }
      if (active) timer = setTimeout(() => void poll(), 2_000);
    };
    void poll();
    const clock = setInterval(() => setNow(Date.now()), 1_000);
    return () => {
      active = false; mounted.current = false; generation.current++;
      if (timer !== undefined) clearTimeout(timer); clearInterval(clock);
    };
    // Reopening the page only observes a native user-started connection.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [clientId, refreshEpoch]);
  useEffect(() => {
    let active = true;
    setProjects([]); setChangedSelection(null); setProjectsUnavailable(false);
    if (allowGitStatus && window.__TAURI_INTERNALS__) {
      void bounded(invoke("remote_mcp_relay_projects")).then(raw => {
        if (!active) return;
        const options = parseRemoteMcpProjectOptions(raw);
        if (!options) throw new Error("invalid_project_options");
        setProjects(options);
      }).catch(() => { if (active) setProjectsUnavailable(true); });
    }
    return () => { active = false; };
  }, [allowGitStatus, refreshEpoch]);
  useEffect(() => {
    if (snapshot?.state === "connected" && !isRemoteMcpRelayLive(snapshot, now)) {
      setSnapshot(remoteMcpRelayStale(snapshot));
    }
  }, [snapshot, now]);
  // Until it is changed, the form offers what was selected last.
  const selectedProjects = (changedSelection ?? snapshot?.selectedProjectIds ?? []).filter(id => projects.some(project => project.id === id));
  const command = async (stop: boolean) => {
    if (!window.__TAURI_INTERNALS__ || (stop ? stopping : pending.current || !canStart || remoteMcpRelayActive(snapshot))) return;
    const operation = ++generation.current;
    pending.current = true; setBusy(true); setStopping(stop);
    if (stop) setSnapshot(null);
    try {
      await bounded(stop ? invoke("remote_mcp_relay_stop", { clientId }) : invoke("remote_mcp_relay_start", { clientId,
        projectIds: selectedProjects, allowTerminalProfiles: allowTerminalProfiles && enableTerminalProfiles, remember }));
      accept(await bounded(invoke("remote_mcp_relay_status", { clientId })), operation);
    } catch { fail(operation); }
    finally {
      if (mounted.current && operation === generation.current) {
        pending.current = false; setBusy(false); setStopping(false);
      }
    }
  };
  const live = isRemoteMcpRelayLive(snapshot, now);
  const active = remoteMcpRelayActive(snapshot);
  const waiting = !!snapshot?.remembered && !active;
  return <section className="remote-mcp-relay" aria-label={t("remoteMcp.relay.title")}>
    <strong>{t("remoteMcp.relay.title")}</strong>
    <p role="status" aria-live="polite" data-live={live ? "yes" : "no"}>
      {t(("remoteMcp.relay.state." + (unavailable ? "unavailable" : snapshot?.state ?? "idle")) as TKey)}
    </p>
    <p>{t(waiting ? "remoteMcp.relay.waiting" : snapshot?.remembered ? "remoteMcp.relay.scopeRemembered" : "remoteMcp.relay.scope")}</p>
    {approved && !allowGitStatus ? <small>{t("remoteMcp.relay.gitNeedsScope")}</small> : null}
    {allowGitStatus && !active ? <fieldset className="remote-mcp-git-projects" disabled={busy || !canStart}>
      <legend>{t("remoteMcp.relay.gitProjects", { count: REMOTE_MCP_MAX_PROJECTS })}</legend>
      <small>{t(allowProjectRead ? "remoteMcp.relay.readScope" : "remoteMcp.relay.gitScope")}</small>
      {projects.length ? <div>{projects.map(project => <label key={project.id}><input type="checkbox"
        checked={selectedProjects.includes(project.id)} disabled={!selectedProjects.includes(project.id) && selectedProjects.length >= REMOTE_MCP_MAX_PROJECTS}
        onChange={event => setChangedSelection(event.target.checked ? [...selectedProjects, project.id] : selectedProjects.filter(id => id !== project.id))} />
        <span>{project.name}{project.id !== project.name ? <small>{project.id}</small> : null}</span></label>)}</div> : null}
      {!projects.length ? <p>{t(projectsUnavailable ? "remoteMcp.relay.projectsUnavailable" : "remoteMcp.relay.noProjects")}</p> : null}
    </fieldset> : null}
    {allowTerminalProfiles ? <label className="remote-mcp-git-opt-in"><input type="checkbox"
      checked={enableTerminalProfiles} disabled={busy || active || !canStart}
      onChange={event => setEnableTerminalProfiles(event.target.checked)} />{t("remoteMcp.terminal.connectOptIn")}</label> : null}
    {approved && !active ? <label className="remote-mcp-git-opt-in"><input type="checkbox" checked={remember} disabled={busy || !canStart}
      onChange={event => setRemember(event.target.checked)} />{t("remoteMcp.relay.remember")}</label> : null}
    {live && snapshot?.readOnlyGitStatusEnabled ? <p role="status">{t(snapshot.projectToolsEnabled ? "remoteMcp.relay.readActive" : "remoteMcp.relay.gitActive", { projects: snapshot.approvedProjectIds.join(", ") })}</p> : null}
    <div className="remote-mcp-owner-actions">
      {active ? null : <button type="button" className="secondary compact-button" disabled={busy || !canStart || (enableTerminalProfiles && !selectedProjects.length)}
        onClick={() => void command(false)}>{t(allowTerminalProfiles && enableTerminalProfiles ? "remoteMcp.terminal.start" : !allowGitStatus || !selectedProjects.length ? "remoteMcp.relay.start" : allowProjectRead ? "remoteMcp.relay.startRead" : "remoteMcp.relay.startGit")}</button>}
      {active || busy || unavailable || waiting ? <button type="button" className="ghost compact-button" disabled={stopping}
        onClick={() => void command(true)}>{t(waiting && !busy ? "remoteMcp.relay.forget" : "remoteMcp.relay.stop")}</button> : null}
    </div>
    {allowTerminalProfiles ? <RemoteMcpTerminalPanel clientId={clientId} clientName={clientName} active={live && !!snapshot?.terminalProfilesEnabled} connectionActive={active}
      projects={projects.filter(project => snapshot?.approvedProjectIds.includes(project.id))}
      factors={factors} canInteract={!busy && canReviewTerminal} onBusy={onTerminalBusy} /> : null}
    {snapshot?.runningCommands.length ? <RemoteMcpRunningCommands running={snapshot.runningCommands} now={now} /> : null}
    {clientId && allowProjectRun && selectedProjects.length ? <RemoteMcpCommands clientId={clientId} clientName={clientName} refreshEpoch={refreshEpoch}
      projects={projects.filter(project => selectedProjects.includes(project.id))} disabled={busy || !canStart} /> : null}
    {snapshot?.readings.length ? <RemoteMcpReadings readings={snapshot.readings} /> : null}
    {!approved && !active ? <small>{t("remoteMcp.relay.needsClient")}</small> : null}
    {unavailable || snapshot?.state === "blocked" || (snapshot?.state === "reconnecting" && snapshot.errorCode)
      ? <p role="alert">{t("remoteMcp.relay.recovery")}</p> : null}
  </section>;
}
