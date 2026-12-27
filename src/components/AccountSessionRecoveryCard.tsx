// Created by NMKato Solutions
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Loader2, LogIn } from "lucide-react";
import { useT } from "../i18n";
import { createAccountSessionRecovery, type SessionRecoveryState } from "../lib/accountSessionRecovery";
import { accountSessionRecoveryCopy } from "../lib/accountSessionRecoveryCopy";
import "./accountSessionRecovery.css";

export function AccountSessionRecoveryCard({ email, requestEpoch = 0, needsRecovery = false, onRecovered }: {
  email: string; requestEpoch?: number; needsRecovery?: boolean; onRecovered: () => void;
}) {
  const { lang } = useT(), copy = accountSessionRecoveryCopy(lang);
  const titleId = useId(), hintId = useId();
  const enabled = import.meta.env.VITE_KATOOS_AUTH_QA === "1";
  const [expanded, setExpanded] = useState(needsRecovery || requestEpoch > 0);
  const [password, setPassword] = useState("");
  const [state, setState] = useState<SessionRecoveryState>({ phase: "idle" });
  const passwordInput = useRef<HTMLInputElement>(null);
  const focusedRequest = useRef(0);
  const recovery = useRef<ReturnType<typeof createAccountSessionRecovery> | null>(null);
  useEffect(() => {
    const current = createAccountSessionRecovery(email, enabled, invoke, setState);
    recovery.current = current;
    setState({ phase: "idle" }); setPassword("");
    return () => { current.dispose(); if (recovery.current === current) recovery.current = null; };
  }, [email, enabled]);
  useEffect(() => { if (needsRecovery) setExpanded(true); }, [needsRecovery]);
  useEffect(() => {
    if (requestEpoch > 0) setExpanded(true);
  }, [requestEpoch]);
  useLayoutEffect(() => {
    if (!expanded || requestEpoch < 1 || focusedRequest.current === requestEpoch) return;
    // Focus only after the open state is committed, once per explicit request.
    focusedRequest.current = requestEpoch;
    passwordInput.current?.scrollIntoView({ block: "center", behavior: "auto" });
    passwordInput.current?.focus({ preventScroll: true });
  }, [expanded, requestEpoch]);
  const submit = async () => {
    if (state.phase === "pending") return;
    const submittedPassword = password;
    // Clear the visible field before waiting; never log, persist or echo it.
    setPassword("");
    if (await recovery.current?.renew(submittedPassword)) onRecovered();
  };
  if (!enabled) return null;
  const busy = state.phase === "pending";
  return <details className="account-session-recovery glass" id="ks40-account-session"
    open={expanded} onToggle={event => {
      setExpanded(event.currentTarget.open);
      if (!event.currentTarget.open) setPassword("");
    }}>
    <summary id={titleId}><LogIn size={18} aria-hidden="true" />{copy.title}</summary>
    <div role="group" aria-labelledby={titleId} aria-busy={busy}>
      <p>{copy.description}</p>
      <form onSubmit={event => { event.preventDefault(); void submit(); }}>
        <label>{copy.email}<input type="email" autoComplete="username" value={email} readOnly /></label>
        <label>{copy.password}<input ref={passwordInput} type="password" autoComplete="current-password"
          aria-describedby={hintId} value={password} required disabled={busy}
          onChange={event => setPassword(event.target.value)} /></label>
        <button type="submit" className="secondary" disabled={busy || !email.trim() || !password}>
          {busy ? <Loader2 className="spin" size={16} aria-hidden="true" /> : <LogIn size={16} aria-hidden="true" />}
          {busy ? copy.pending : copy.submit}
        </button>
      </form>
      <p id={hintId} className="account-session-hint">{copy.passwordHint} {copy.scope}</p>
      {state.phase === "success" ? <p role="status">{copy.success}</p> : null}
      {state.phase === "error" ? <p role="alert">{copy[state.reason]}</p> : null}
    </div>
  </details>;
}
