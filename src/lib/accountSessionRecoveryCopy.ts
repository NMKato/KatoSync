// Created by NMKato Solutions
const de = {
  title: "Konto und Anmeldung",
  description: "Bestätige die Sitzung deines bestehenden KATOOS-Kontos. GitHub-Verknüpfung, Geräteschlüssel und Projekte bleiben erhalten.",
  scope: "Neue Geräte- und MCP-Freigaben werden anschließend getrennt bestätigt.",
  email: "Bestehendes KATOOS-Konto", password: "Passwort",
  passwordHint: "Das Passwort wird nur für diese Anmeldung verwendet.",
  submit: "Sitzung erneuern", pending: "Sitzung wird geprüft …",
  success: "KATOOS-Sitzung bestätigt. Die Verbindungsstatus werden neu geprüft.",
  rejected: "Die Anmeldung wurde abgelehnt. Bitte Passwort prüfen und erneut versuchen.",
  changed: "Das aktive Konto hat sich geändert. Öffne diese Kontokarte erneut und melde dasselbe Konto an.",
  keychain: "Die Sitzung konnte nicht im Systemschlüsselbund gespeichert werden. Bitte den Systemdialog prüfen und erneut versuchen.",
  unavailable: "Die Sitzung konnte derzeit nicht bestätigt werden. Bitte Verbindung prüfen und erneut versuchen.",
  missing: "Es ist kein bestehendes Konto gespeichert. Bitte die reguläre Anmeldung verwenden.",
  disabled: "Die Sitzungserneuerung ist in diesem Build nicht verfügbar.",
};
type Copy = { [K in keyof typeof de]: string };
const en: Copy = {
  title: "Account and sign-in",
  description: "Confirm the session for your existing KATOOS account. Your GitHub connection, device keys and projects are preserved.",
  scope: "New device and MCP permissions are confirmed separately afterwards.",
  email: "Existing KATOOS account", password: "Password",
  passwordHint: "Your password is used only for this sign-in.",
  submit: "Renew session", pending: "Verifying session…",
  success: "KATOOS session confirmed. Connection status is being checked again.",
  rejected: "Sign-in was rejected. Check your password and try again.",
  changed: "The active account changed. Reopen this account card and sign in to the same account.",
  keychain: "The session could not be saved in the system keychain. Check the system prompt and try again.",
  unavailable: "The session could not be verified right now. Check your connection and try again.",
  missing: "No existing account is saved. Use the regular sign-in screen.",
  disabled: "Session renewal is not available in this build.",
};
const es: Copy = {
  title: "Cuenta e inicio de sesión",
  description: "Confirma la sesión de tu cuenta KATOOS existente. Se conservan la conexión con GitHub, las claves de los dispositivos y los proyectos.",
  scope: "Los nuevos permisos de dispositivos y MCP se confirman después por separado.",
  email: "Cuenta KATOOS existente", password: "Contraseña",
  passwordHint: "La contraseña solo se utiliza para este inicio de sesión.",
  submit: "Renovar sesión", pending: "Verificando sesión…",
  success: "Sesión KATOOS confirmada. Se está comprobando de nuevo el estado de las conexiones.",
  rejected: "El inicio de sesión fue rechazado. Comprueba la contraseña e inténtalo de nuevo.",
  changed: "La cuenta activa ha cambiado. Abre de nuevo esta tarjeta e inicia sesión en la misma cuenta.",
  keychain: "No se pudo guardar la sesión en el llavero del sistema. Comprueba el diálogo del sistema e inténtalo de nuevo.",
  unavailable: "No se pudo verificar la sesión en este momento. Comprueba la conexión e inténtalo de nuevo.",
  missing: "No hay una cuenta existente guardada. Utiliza la pantalla de inicio de sesión.",
  disabled: "La renovación de sesión no está disponible en esta compilación.",
};
const ru: Copy = {
  title: "Учётная запись и вход",
  description: "Подтвердите сессию существующей учётной записи KATOOS. Подключение GitHub, ключи устройств и проекты сохранятся.",
  scope: "Новые разрешения для устройств и MCP затем подтверждаются отдельно.",
  email: "Существующая учётная запись KATOOS", password: "Пароль",
  passwordHint: "Пароль используется только для этого входа.",
  submit: "Обновить сессию", pending: "Проверка сессии…",
  success: "Сессия KATOOS подтверждена. Состояние подключений проверяется заново.",
  rejected: "Вход отклонён. Проверьте пароль и повторите попытку.",
  changed: "Активная учётная запись изменилась. Снова откройте эту карточку и войдите в ту же учётную запись.",
  keychain: "Не удалось сохранить сессию в системной связке ключей. Проверьте системный диалог и повторите попытку.",
  unavailable: "Сейчас не удалось подтвердить сессию. Проверьте соединение и повторите попытку.",
  missing: "Существующая учётная запись не сохранена. Используйте обычный экран входа.",
  disabled: "Обновление сессии недоступно в этой сборке.",
};
export function accountSessionRecoveryCopy(lang: string): Copy {
  return lang === "de" ? de : lang === "es" ? es : lang === "ru" ? ru : en;
}
