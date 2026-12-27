// Created by NMKato Solutions
export type SessionRecoveryFailure =
  | "rejected" | "changed" | "keychain" | "unavailable" | "missing" | "disabled";
export type SessionRecoveryState =
  | { phase: "idle" | "pending" | "success" }
  | { phase: "error"; reason: SessionRecoveryFailure };
export type SessionRecoveryInvoke = (
  command: "renew_katoos_qa_session",
  args: { email: string; password: string }
) => Promise<unknown>;

function failureReason(error: unknown): SessionRecoveryFailure {
  const code = error instanceof Error ? error.message : String(error);
  if (code === "KATOOS_QA_REAUTH_REJECTED") return "rejected";
  if (code === "KATOOS_QA_REAUTH_ACCOUNT_MISMATCH" || code === "KATOOS_SESSION_CHANGED") return "changed";
  if (code === "KATOOS_QA_REAUTH_KEYCHAIN_FAILED") return "keychain";
  if (code === "KATOOS_QA_REAUTH_NO_EXISTING_ACCOUNT") return "missing";
  if (code === "KATOOS_QA_REAUTH_DISABLED") return "disabled";
  return "unavailable";
}

// Owns only the in-flight UI request, never credentials or device permissions.
// Disposing an old account surface makes its late native result inert.
export function createAccountSessionRecovery(
  accountEmail: string,
  enabled: boolean,
  invoke: SessionRecoveryInvoke,
  publish: (state: SessionRecoveryState) => void,
) {
  const email = accountEmail.trim();
  let active = true;
  let pending = false;
  return {
    async renew(password: string): Promise<boolean> {
      if (!active || pending) return false;
      if (!enabled || !email || !password) {
        publish({ phase: "error", reason: !enabled ? "disabled" : !email ? "missing" : "rejected" });
        return false;
      }
      pending = true;
      publish({ phase: "pending" });
      try {
        const response = await invoke("renew_katoos_qa_session", { email, password });
        if (!active) return false;
        const result = response as { loggedIn?: unknown; email?: unknown } | null;
        if (!result || result.loggedIn !== true || typeof result.email !== "string" ||
            result.email.trim().toLowerCase() !== email.toLowerCase()) {
          publish({ phase: "error", reason: "changed" });
          return false;
        }
        publish({ phase: "success" });
        return true;
      } catch (error) {
        if (active) publish({ phase: "error", reason: failureReason(error) });
        return false;
      } finally {
        pending = false;
      }
    },
    dispose() { active = false; },
  };
}
