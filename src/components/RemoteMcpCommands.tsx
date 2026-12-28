// Created by Nikolas Kato on 28.12.2026
import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useT } from "../i18n";
import { parseRemoteMcpProjectCommands, remoteMcpCommandRefusal, REMOTE_MCP_COMMAND_LENGTH, type RemoteMcpCommandRefusal,
  type RemoteMcpProjectCommands, type RemoteMcpRunningCommand } from "../lib/remoteMcpCommands";
import type { RemoteMcpProjectOption } from "../lib/remoteMcpRelayState";

/** What runs right now. It can always be ended here, whatever became of the connection. */
export function RemoteMcpRunningCommands({ running, now }: { running: RemoteMcpRunningCommand[]; now: number }) {
  const { t } = useT();
  const [stopping, setStopping] = useState<string[]>([]);
  const stop = (runId: string) => {
    setStopping(ids => [...ids, runId]);
    void invoke("remote_mcp_relay_stop_command", { runId }).catch(() => setStopping(ids => ids.filter(id => id !== runId)));
  };
  const since = (startedAt: number) => {
    const seconds = Math.max(0, Math.floor((now - startedAt) / 1_000));
    return seconds < 120 ? t("remoteMcp.command.seconds", { seconds }) : t("remoteMcp.command.minutes", { minutes: Math.floor(seconds / 60) });
  };
  return <section className="remote-mcp-commands" aria-label={t("remoteMcp.command.running")}>
    <strong>{t("remoteMcp.command.running")}</strong>
    <ul>{running.map(command => <li key={command.runId}>
      <span><code>{command.line}</code><small>{command.projectId}{command.folder ? ` / ${command.folder}` : ""} · {since(command.startedAt)}</small></span>
      <button type="button" className="secondary compact-button" disabled={stopping.includes(command.runId)}
        onClick={() => stop(command.runId)}>{t(stopping.includes(command.runId) ? "remoteMcp.command.stopping" : "remoteMcp.command.stop")}</button>
    </li>)}</ul>
  </section>;
}

/** The owner decides line by line what a chat may start in a project. */
export function RemoteMcpCommands({ clientId, clientName, projects, disabled, refreshEpoch }: {
  clientId: string; clientName: string; projects: RemoteMcpProjectOption[]; disabled: boolean; refreshEpoch: number;
}) {
  const { t } = useT();
  const [chosen, setChosen] = useState("");
  const [commands, setCommands] = useState<RemoteMcpProjectCommands | null>(null);
  const [refusal, setRefusal] = useState<RemoteMcpCommandRefusal | null>(null);
  const [busy, setBusy] = useState(false);
  const [line, setLine] = useState("");
  const [folder, setFolder] = useState("");
  const latest = useRef(0);
  const projectId = projects.some(project => project.id === chosen) ? chosen : projects[0]?.id ?? "";
  const change = async (input: { approveLine?: string; folder?: string; removeId?: string }) => {
    const operation = ++latest.current;
    setBusy(true); setRefusal(null);
    try {
      const known = parseRemoteMcpProjectCommands(await invoke("remote_mcp_relay_commands", { clientId, projectId, ...input }));
      if (operation !== latest.current) return false;
      if (!known) throw new Error("invalid_commands");
      setCommands(known);
      return true;
    } catch (error) {
      if (operation === latest.current) setRefusal(remoteMcpCommandRefusal(error));
      return false;
    } finally { if (operation === latest.current) setBusy(false); }
  };
  useEffect(() => {
    setCommands(null); setLine(""); setFolder("");
    if (projectId && window.__TAURI_INTERNALS__) void change({});
    return () => { latest.current++; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [clientId, projectId, refreshEpoch]);
  const own = async () => {
    if (await change({ approveLine: line, folder })) { setLine(""); setFolder(""); }
  };
  const locked = busy || disabled;
  const where = (folder: string) => folder ? <small>{t("remoteMcp.command.in", { folder })}</small> : null;
  return <section className="remote-mcp-commands" aria-label={t("remoteMcp.command.title")} aria-busy={busy}>
    <strong>{t("remoteMcp.command.title")}</strong>
    <p>{t("remoteMcp.command.scope", { client: clientName })}</p>
    {projects.length > 1 ? <label>{t("remoteMcp.command.project")}<select value={projectId} disabled={busy}
      onChange={event => setChosen(event.target.value)}>{projects.map(project => <option key={project.id} value={project.id}>{project.name}</option>)}</select></label> : null}
    {commands ? <>
      {commands.approved.length ? <ul>{commands.approved.map(command => <li key={command.id}>
        <span><code>{command.line}</code>{where(command.folder)}</span>
        <button type="button" className="ghost compact-button" disabled={locked}
          aria-label={t("remoteMcp.command.removeLine", { line: command.line })}
          onClick={() => void change({ removeId: command.id })}>{t("remoteMcp.command.remove")}</button>
      </li>)}</ul> : <p>{t("remoteMcp.command.none")}</p>}
      {commands.suggestions.length ? <details>
        <summary>{t("remoteMcp.command.suggestions", { count: commands.suggestions.length })}</summary>
        <ul>{commands.suggestions.map(command => <li key={`${command.folder}/${command.line}`}>
          <span><code>{command.line}</code>{where(command.folder)}{command.script ? <small title={command.script}>{command.script}</small> : null}</span>
          <button type="button" className="secondary compact-button" disabled={locked}
            aria-label={t("remoteMcp.command.approveLine", { line: command.line })}
            onClick={() => void change({ approveLine: command.line, folder: command.folder })}>{t("remoteMcp.command.approve")}</button>
        </li>)}</ul>
      </details> : null}
      <form onSubmit={event => { event.preventDefault(); void own(); }}>
        <label>{t("remoteMcp.command.own")}<input value={line} maxLength={REMOTE_MCP_COMMAND_LENGTH} disabled={locked} spellCheck={false}
          autoCapitalize="off" autoCorrect="off" autoComplete="off" placeholder="npm run test" onChange={event => setLine(event.target.value)} /></label>
        <label>{t("remoteMcp.command.folder")}<input value={folder} maxLength={1024} disabled={locked} spellCheck={false}
          autoCapitalize="off" autoCorrect="off" autoComplete="off" placeholder="apps/website" onChange={event => setFolder(event.target.value)} /></label>
        <button type="submit" className="secondary compact-button" disabled={locked || !line.trim()}>{t("remoteMcp.command.approve")}</button>
      </form>
    </> : busy ? <p role="status">{t("remoteMcp.command.loading")}</p> : null}
    {refusal ? <p role="alert">{t(`remoteMcp.command.refused.${refusal}`)}</p> : null}
  </section>;
}
