// Created by Nikolas Kato on 28.12.2026
import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ChevronRight, ShieldCheck, X } from "lucide-react";
import { useT } from "../i18n";
import { REMOTE_MCP_APPROVAL_CHANGED, remoteMcpEnd, remoteMcpRenewalsDue, type RemoteMcpRenewal } from "../lib/remoteMcpOwnerReview";

const LOOK_MS = 6 * 3_600_000;
const RETRY_MS = 10 * 60_000;

/** Says in time that an approval ends, so that no chat loses its devices unexpectedly. */
export function RemoteMcpRenewalReminder({ onOpen }: { onOpen: () => void }) {
  const { t, lang } = useT();
  const [due, setDue] = useState<RemoteMcpRenewal[]>([]);
  const [dismissed, setDismissed] = useState<string[]>([]);
  useEffect(() => {
    if (import.meta.env.VITE_KATOOS_AUTH_QA !== "1" || !window.__TAURI_INTERNALS__) return;
    let round = 0, timer: ReturnType<typeof setTimeout> | undefined;
    const look = async () => {
      const current = ++round;
      clearTimeout(timer);
      const found = await remoteMcpRenewalsDue(invoke, Date.now()).catch(() => null);
      if (current !== round) return;
      if (found) setDue(found);
      timer = setTimeout(() => void look(), found ? LOOK_MS : RETRY_MS);
    };
    const again = () => void look();
    again();
    window.addEventListener(REMOTE_MCP_APPROVAL_CHANGED, again);
    return () => { round++; clearTimeout(timer); window.removeEventListener(REMOTE_MCP_APPROVAL_CHANGED, again); };
  }, []);
  const next = due.find(({ id, expiresAt }) => !dismissed.includes(id + expiresAt));
  if (!next) return null;
  const now = Date.now(), dismiss = () => setDismissed(items => [...items, next.id + next.expiresAt]);
  return <aside className="account-device-notification remote-mcp-reminder" role="status" aria-live="polite">
    <span className="account-device-icon"><ShieldCheck size={23} aria-hidden="true" /></span>
    <div><strong>{t("remoteMcp.owner.remindTitle", { client: next.name })}</strong>
      <p>{t(Date.parse(next.expiresAt) > now ? "remoteMcp.owner.extendSoon" : "remoteMcp.owner.extendExpired", { date: remoteMcpEnd(next.expiresAt, now, lang) })}</p>
      <button type="button" className="link-button" onClick={() => { dismiss(); onOpen(); }}>{t("remoteMcp.owner.remindOpen")}<ChevronRight size={15} aria-hidden="true" /></button></div>
    <button type="button" className="ghost account-device-dismiss" aria-label={t("hint.dismiss")} onClick={dismiss}><X size={17} /></button>
  </aside>;
}
