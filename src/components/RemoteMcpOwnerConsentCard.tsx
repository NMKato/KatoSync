// Created by NMKato Solutions
import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { RefreshCcw, ShieldCheck } from "lucide-react";
import { useT, type TKey } from "../i18n";
import { RemoteMcpRelayPanel } from "./RemoteMcpRelayPanel";
import { RemoteMcpCurrentDevicePanel } from "./RemoteMcpCurrentDevicePanel";
import { RemoteMcpMfaEnrollmentPanel } from "./RemoteMcpMfaEnrollmentPanel";
import { needsRemoteMcpEnrollment, parseRemoteMcpClients, parseRemoteMcpOwnerSnapshot, parseRemoteMcpPreparedReview, remoteMcpClientLabel, remoteMcpEnd,
  remoteMcpEndsSoon, remoteMcpLevel, remoteMcpOwnerRecovery, remoteMcpScopes, remoteMcpScopeText, type RemoteMcpDecision, type RemoteMcpLevel,
  type RemoteMcpListedClient, type RemoteMcpOwnerSnapshot, type RemoteMcpPreparedReview, REMOTE_MCP_APPROVAL_CHANGED } from "../lib/remoteMcpOwnerReview";

/** Several clients, one card: each has its own approval, device consent and connection. */
export function RemoteMcpOwnerConsentCard({ refreshEpoch = 0 }: { refreshEpoch?: number }) {
  const { t, lang } = useT();
  const enabled = import.meta.env.VITE_KATOOS_AUTH_QA === "1";
  const [clients, setClients] = useState<RemoteMcpListedClient[]>([]);
  const [chosenId, setChosenId] = useState<string | null>(null);
  const [locked, setLocked] = useState(false);
  const [changes, setChanges] = useState(0);
  const [now, setNow] = useState(Date.now());
  const onChanged = useCallback(() => {
    setChanges(count => count + 1);
    window.dispatchEvent(new Event(REMOTE_MCP_APPROVAL_CHANGED));
  }, []);
  useEffect(() => {
    if (!enabled || !window.__TAURI_INTERNALS__) return;
    let active = true;
    invoke("remote_mcp_owner_clients").then(raw => {
      const listed = parseRemoteMcpClients(raw);
      if (active && listed) { setClients(listed); setNow(Date.now()); }
      // Without a list, such as from an older service, the first client stays usable.
    }).catch(() => {});
    return () => { active = false; };
  }, [enabled, refreshEpoch, changes]);
  useEffect(() => {
    if (!enabled) return;
    const timer = setInterval(() => setNow(Date.now()), 60_000);
    return () => clearInterval(timer);
  }, [enabled]);

  if (!enabled) return null;
  const chosen = clients.find(client => client.id === chosenId) ?? null;
  const shown = chosen ?? clients[0] ?? null;
  const names = clients.map(client => client.name);
  const state = ({ available, grant }: RemoteMcpListedClient) => !available ? t("remoteMcp.clients.unavailable") :
    !grant ? t("remoteMcp.clients.none") : Date.parse(grant.expiresAt) <= now ? t("remoteMcp.clients.expired") :
      grant.status === "approved" ? t("remoteMcp.clients.approved", { date: remoteMcpEnd(grant.expiresAt, now, lang) }) : t("remoteMcp.clients.pending");
  return <section className="remote-mcp-owner-card glass" id="ks40-mcp" tabIndex={-1} aria-label={t("remoteMcp.owner.title")}>
    {clients.length > 1 ? <div className="remote-mcp-clients" role="group" aria-label={t("remoteMcp.clients.label")}>
      {clients.map((client, index) => <button key={client.id} type="button" aria-pressed={client === shown}
        disabled={client !== shown && (locked || !client.available)} onClick={() => setChosenId(client.id)}>
        <strong>{client.name ? remoteMcpClientLabel(client.name, names) : t("remoteMcp.clients.unnamed", { number: index + 1 })}</strong>
        <small>{state(client)}</small>
      </button>)}
    </div> : null}
    <RemoteMcpClientPanel key={chosen?.id ?? "first"} clientId={shown?.id ?? null} names={names}
      refreshEpoch={refreshEpoch} onLocked={setLocked} onChanged={onChanged} />
  </section>;
}

function RemoteMcpClientPanel({ clientId, names, refreshEpoch, onLocked, onChanged }: {
  clientId: string | null; names: (string | null)[]; refreshEpoch: number;
  onLocked: (locked: boolean) => void; onChanged: () => void;
}) {
  const { t, lang } = useT();
  const [snapshot, setSnapshot] = useState<RemoteMcpOwnerSnapshot | null>(null);
  // Stays known while the state is read again, so a running connection keeps its client.
  const [target, setTarget] = useState<RemoteMcpOwnerSnapshot["targetClient"] | null>(null);
  const [review, setReview] = useState<RemoteMcpPreparedReview | null>(null);
  const [factorId, setFactorId] = useState("");
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [deviceReady, setDeviceReady] = useState(false);
  const [deviceReviewBusy, setDeviceReviewBusy] = useState(false);
  const [enrollmentBusy, setEnrollmentBusy] = useState(false);
  const [failure, setFailure] = useState<ReturnType<typeof remoteMcpOwnerRecovery> | null>(null);
  const [notice, setNotice] = useState<"requested" | "approved" | "revoked" | "renewed" | null>(null);
  const [chosenLevel, setChosenLevel] = useState<RemoteMcpLevel | null>(null);
  const [includeTerminalProfiles, setIncludeTerminalProfiles] = useState(false);
  const [terminalReviewBusy, setTerminalReviewBusy] = useState(false);
  const [now, setNow] = useState(Date.now());
  const generation = useRef(0);
  const pending = useRef(false);
  const mounted = useRef(false);
  const reviewId = useRef<string | null>(null);

  const clearReview = useCallback(() => {
    const id = reviewId.current;
    reviewId.current = null; setReview(null); setCode("");
    if (id && window.__TAURI_INTERNALS__) {
      void invoke("remote_mcp_owner_cancel_review", { reviewId: id }).catch(() => {});
    }
  }, []);
  const acceptSnapshot = (raw: unknown, operation: number) => {
    if (!mounted.current || operation !== generation.current) return;
    const observed = parseRemoteMcpOwnerSnapshot(raw);
    if (!observed || (clientId && observed.targetClient.id !== clientId)) throw new Error("invalid_native_receipt");
    setSnapshot(observed); setTarget(observed.targetClient);
    setFactorId(current => observed.factors.some(factor => factor.id === current)
      ? current : observed.factors[0]?.id ?? "");
    setFailure(null);
  };
  const fail = (cause: unknown, operation: number) => {
    if (!mounted.current || operation !== generation.current) return;
    clearReview(); setSnapshot(null); setFailure(remoteMcpOwnerRecovery(cause));
  };
  const refresh = async () => {
    if (!window.__TAURI_INTERNALS__ || pending.current) return;
    const operation = ++generation.current;
    pending.current = true; setBusy(true); setNotice(null); setFailure(null);
    clearReview(); setSnapshot(null);
    try { acceptSnapshot(await invoke("remote_mcp_owner_snapshot", { clientId }), operation); }
    catch (cause) { fail(cause, operation); }
    finally {
      if (mounted.current && generation.current === operation) { pending.current = false; setBusy(false); }
    }
  };

  useEffect(() => {
    mounted.current = true; pending.current = false;
    void refresh();
    return () => {
      mounted.current = false; generation.current++; pending.current = false;
      const id = reviewId.current; reviewId.current = null;
      if (id && window.__TAURI_INTERNALS__) {
        void invoke("remote_mcp_owner_cancel_review", { reviewId: id }).catch(() => {});
      }
    };
    // An account-keyed parent remount and native auth generation fence stale owner work.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [refreshEpoch]);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), review ? 1_000 : 60_000);
    return () => clearInterval(timer);
  }, [review?.reviewId]);
  useEffect(() => {
    if (review && review.expiresAt <= now) {
      clearReview(); setFailure("changed");
    }
  }, [review, now, clearReview]);

  const requestClient = async () => {
    if (pending.current || deviceReviewBusy || enrollmentBusy || !snapshot?.canRequestClient || review) return;
    const operation = ++generation.current;
    pending.current = true; setBusy(true); setNotice(null); setFailure(null);
    try {
      acceptSnapshot(await invoke("remote_mcp_owner_request_client", {
        clientId: snapshot.targetClient.id, level, includeTerminalProfiles: terminalProfiles,
      }), operation);
      if (mounted.current && operation === generation.current) { setNotice("requested"); onChanged(); }
    } catch (cause) { fail(cause, operation); }
    finally {
      if (mounted.current && operation === generation.current) { pending.current = false; setBusy(false); }
    }
  };
  const prepare = async (action: RemoteMcpDecision) => {
    if (pending.current || deviceReviewBusy || enrollmentBusy || !snapshot?.clientGrant || !snapshot.revision || review ||
        !snapshot.factors.some(factor => factor.id === factorId) ||
        !(action === "approve_client" ? snapshot.canApprove : action === "renew_client" ? snapshot.canRenew : snapshot.canRevoke)) return;
    const operation = ++generation.current;
    pending.current = true; setBusy(true); setCode(""); setNotice(null); setFailure(null);
    try {
      const raw = await invoke("remote_mcp_owner_prepare_decision", {
        clientId: snapshot.targetClient.id, action, grantId: snapshot.clientGrant.id, expectedRevision: snapshot.revision, factorId,
        level: action === "renew_client" ? level : null,
      });
      if (!mounted.current || operation !== generation.current) return;
      const checked = parseRemoteMcpPreparedReview(raw, {
        action, targetClientId: snapshot.targetClient.id, nowMs: Date.now(),
        allowedTools: action === "renew_client" ? remoteMcpScopes(level) : snapshot.allowedTools,
      });
      if (!checked) throw new Error("invalid_native_receipt");
      reviewId.current = checked.reviewId; setReview(checked);
    } catch (cause) { fail(cause, operation); }
    finally {
      if (mounted.current && operation === generation.current) { pending.current = false; setBusy(false); }
    }
  };
  const confirm = async () => {
    if (pending.current || !review || review.expiresAt <= Date.now() || !/^\d{6}$/.test(code)) return;
    const operation = ++generation.current;
    const currentReview = review;
    const enteredCode = code;
    // OTP is transient and cleared before any network result or rerender.
    setCode(""); setReview(null); reviewId.current = null;
    pending.current = true; setBusy(true); setNotice(null); setFailure(null);
    try {
      acceptSnapshot(await invoke("remote_mcp_owner_confirm_decision", {
        reviewId: currentReview.reviewId, code: enteredCode,
      }), operation);
      if (mounted.current && operation === generation.current) {
        setNotice(currentReview.action === "approve_client" ? "approved" : currentReview.action === "renew_client" ? "renewed" : "revoked");
        setChosenLevel(null); onChanged();
      }
    } catch (cause) { fail(cause, operation); }
    finally {
      setCode("");
      if (mounted.current && operation === generation.current) { pending.current = false; setBusy(false); }
    }
  };

  const grantEnd = snapshot?.clientGrant?.expiresAt ?? null;
  const grantExpired = !!grantEnd && Date.parse(grantEnd) <= now;
  const endsAt = grantEnd ? remoteMcpEnd(grantEnd, now, lang) : "";
  // Without a choice an approval keeps its level, and a new request starts with the lowest.
  const offered = snapshot?.offeredLevels ?? [];
  const current = snapshot?.clientGrant ? remoteMcpLevel(snapshot.allowedTools) : null;
  const level = [chosenLevel, current].find(item => item && offered.includes(item)) ?? "status";
  const terminalProfiles = includeTerminalProfiles && level === "git";
  const childBusy = deviceReviewBusy || enrollmentBusy || terminalReviewBusy;
  // Changing the client would cancel an open review.
  const locked = !!review || childBusy || (busy && !!snapshot);
  useEffect(() => { onLocked(locked); return () => onLocked(false); }, [locked, onLocked]);
  const clientReady = snapshot?.clientGrant?.status === "approved" && !grantExpired;
  const status = !snapshot ? busy ? "loading" : "unavailable" : grantExpired ? "expired" :
    snapshot.clientGrant?.status === "approved" ? "approved" : snapshot.clientGrant ? "pending" : "notRequested";
  const label = target ? remoteMcpClientLabel(target.name, names) : null;
  return <>
    <div className="remote-mcp-owner-heading">
      <div><ShieldCheck size={19} aria-hidden="true" /><strong>{label ? `${label} · ` : ""}{t("remoteMcp.owner.title")}</strong></div>
      <button className="ghost compact-button" type="button" disabled={busy || !!review || childBusy}
        onClick={() => { onChanged(); void refresh(); }} aria-label={t("remoteMcp.owner.refresh")}>
        <RefreshCcw size={16} className={busy ? "spin" : ""} />{t("remoteMcp.owner.refresh")}
      </button>
    </div>
    <p className="remote-mcp-owner-state" role="status" aria-live="polite">
      {t(("remoteMcp.owner.state." + status) as TKey, { date: endsAt })}
    </p>
    <p>{t("remoteMcp.owner.intro")}</p>
    {snapshot ? <>
      <dl className="remote-mcp-owner-target">
        <div><dt>{t("remoteMcp.owner.target")}</dt><dd>{snapshot.targetClient.name}<small>{snapshot.targetClient.id}</small></dd></div>
        <div><dt>{t("remoteMcp.owner.permissions")}</dt><dd>{snapshot.clientGrant ? t(remoteMcpScopeText(snapshot.allowedTools)) : t("remoteMcp.owner.noScope")}</dd></div>
      </dl>
      <p className="remote-mcp-owner-boundary">{t("remoteMcp.owner.deviceBoundary")}</p>
      {!review && snapshot.canRenew && remoteMcpEndsSoon(snapshot.clientGrant!.expiresAt, now)
        ? <p className="remote-mcp-owner-remind" role="status">{t(grantExpired ? "remoteMcp.owner.extendExpired" : "remoteMcp.owner.extendSoon", { date: endsAt })}</p>
        : !review && grantExpired && snapshot.canRevoke ? <p>{t("remoteMcp.owner.renew")}</p> : null}
      {!review && (snapshot.canRequestClient || snapshot.canRenew) ? <fieldset className="remote-mcp-levels" disabled={busy || childBusy}>
        <legend>{t("remoteMcp.level.legend", { client: label ?? "" })}</legend>
        <div>{offered.map(item => <label key={item} data-selected={item === level}>
          <input type="radio" name="remote-mcp-level" value={item} checked={item === level} onChange={() => setChosenLevel(item)} />
          <span><strong>{t(`remoteMcp.level.${item}`)}</strong><small>{t(`remoteMcp.level.${item}.scope`)}</small></span>
        </label>)}</div>
        {snapshot.canRequestClient && level === "git" ? <label className="remote-mcp-git-opt-in"><input type="checkbox" checked={includeTerminalProfiles}
          onChange={event => setIncludeTerminalProfiles(event.target.checked)} />{t("remoteMcp.terminal.requestScope")}</label> : null}
      </fieldset> : null}
      {!review ? <div className="remote-mcp-owner-actions">
        {snapshot.canRequestClient ? <>
          <button className="secondary compact-button" type="button" disabled={busy || childBusy}
            onClick={() => void requestClient()}>{t("remoteMcp.owner.request")}</button>
        </> : null}
        {(snapshot.canApprove || snapshot.canRevoke || snapshot.canRenew) && snapshot.factors.length > 0 ? <>
          <label>{t("remoteMcp.owner.factor")}
            <select value={factorId} disabled={busy || childBusy} onChange={event => setFactorId(event.target.value)}>
              {snapshot.factors.map((factor, index) => <option key={factor.id} value={factor.id}>
                {factor.friendlyName || t("remoteMcp.owner.factorFallback", { number: index + 1 })}
              </option>)}
            </select>
          </label>
          {snapshot.canRenew ? <button className="primary compact-button" type="button" disabled={busy || childBusy || !factorId}
            onClick={() => void prepare("renew_client")}>
            {level === current ? t("remoteMcp.owner.extend") : t("remoteMcp.owner.changeLevel", { level: t(`remoteMcp.level.${level}`) })}
          </button> : null}
          {snapshot.canApprove || snapshot.canRevoke ? <button className={`${snapshot.canRenew ? "ghost" : "primary"} compact-button`} type="button"
            disabled={busy || childBusy || !factorId || (grantExpired && snapshot.canApprove)}
            onClick={() => void prepare(snapshot.canApprove ? "approve_client" : "revoke_client")}>
            {t(snapshot.canApprove ? "remoteMcp.owner.reviewApprove" : "remoteMcp.owner.reviewRevoke")}
          </button> : null}
        </> : snapshot.clientGrant ? <p>{t(snapshot.approvalState === "totp_enrollment_required"
          ? "remoteMcp.owner.enrollTotp" : "remoteMcp.owner.reviewUnavailable")}</p> : null}
      </div> : <form className="remote-mcp-owner-review" onSubmit={event => { event.preventDefault(); void confirm(); }}>
        <strong>{review.grantExpiresAt ? t("remoteMcp.owner.confirmRenewTitle", { date: remoteMcpEnd(review.grantExpiresAt, now, lang) }) :
          t(review.action === "approve_client" ? "remoteMcp.owner.confirmApproveTitle" : "remoteMcp.owner.confirmRevokeTitle")}</strong>
        <p>{review.targetClient.name} · {t(remoteMcpScopeText(review.allowedTools))}</p>
        {review.grantExpiresAt ? <p>{t("remoteMcp.owner.renewsDevices")}</p> : null}
        <p>{t("remoteMcp.owner.reviewExpires", { seconds: Math.max(0, Math.ceil((review.expiresAt - now) / 1000)) })}</p>
        <label htmlFor="remote-mcp-owner-totp">{t("remoteMcp.owner.code")}</label>
        <input id="remote-mcp-owner-totp" type="password" inputMode="numeric" autoComplete="one-time-code"
          value={code} maxLength={6} pattern="[0-9]{6}" required disabled={busy}
          onChange={event => setCode(event.target.value.replace(/\D/g, "").slice(0, 6))} />
        <small>{t("remoteMcp.owner.codeHint")}</small>
        <div className="remote-mcp-owner-actions">
          <button className="primary compact-button" type="submit" disabled={busy || !/^\d{6}$/.test(code) || review.expiresAt <= now}>
            {t(review.action === "revoke_client" ? "remoteMcp.owner.confirmRevoke" : "remoteMcp.owner.confirmApprove")}
          </button>
          <button className="ghost compact-button" type="button" disabled={busy} onClick={clearReview}>{t("remoteMcp.owner.cancel")}</button>
        </div>
      </form>}
    </> : null}
    {notice ? <p role="status">{t(("remoteMcp.owner.notice." + notice) as TKey, { date: endsAt })}</p> : null}
    {failure ? <p className="remote-mcp-owner-error" role="alert">{t(("remoteMcp.owner.error." + failure) as TKey)}</p> : null}
    <RemoteMcpMfaEnrollmentPanel needed={needsRemoteMcpEnrollment(snapshot)}
      canInteract={!busy && !review && !deviceReviewBusy} refreshEpoch={refreshEpoch}
      onBusy={setEnrollmentBusy} onComplete={() => void refresh()} />
    <RemoteMcpCurrentDevicePanel clientReady={clientReady} clientGrantId={snapshot?.clientGrant?.id ?? null}
      grantRevision={snapshot?.revision ?? null} canRenew={!!snapshot?.canRenew}
      targetClientId={snapshot?.targetClient.id ?? null} factors={snapshot?.factors ?? []} allowedTools={snapshot?.allowedTools ?? []}
      canInteract={!busy && !review && !enrollmentBusy} refreshEpoch={refreshEpoch}
      onReady={setDeviceReady} onReviewBusy={setDeviceReviewBusy} onChanged={() => void refresh()} />
    <RemoteMcpRelayPanel clientId={target?.id ?? clientId} clientName={target?.name ?? ""} approved={clientReady && deviceReady}
      canStart={clientReady && deviceReady && !busy && !review && !childBusy} refreshEpoch={refreshEpoch} allowGitStatus={clientReady && !!snapshot?.allowedTools.includes("git.status")}
      allowProjectRead={clientReady && !!snapshot?.allowedTools.includes("project.read")}
      allowProjectRun={clientReady && !!snapshot?.allowedTools.includes("project.run")}
      allowTerminalProfiles={clientReady && !!snapshot?.allowedTools.includes("terminal.run_profile")}
      factors={snapshot?.factors ?? []} onTerminalBusy={setTerminalReviewBusy}
      canReviewTerminal={!busy && !review && !deviceReviewBusy && !enrollmentBusy} />
  </>;
}
