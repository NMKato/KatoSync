<!-- Created by Nikolas Kato on 27.12.2026 -->

<div align="center">

<img src="docs/images/logo.png" width="118" alt="KatoSync Logo" />

# KatoSync

### Dein Projekt. Deine Agenten. Ein gemeinsamer Arbeitsraum.

**Desktop-App für macOS und Windows, die Projekte, KI-Agenten und deine eigenen Rechner zusammenbringt.**  
Lokal zuerst, mit ausdrücklichen Freigaben.

[![Status: Beta](https://img.shields.io/badge/Status-Beta-F97316)](https://github.com/NMKato/KatoSync/releases)
[![Tauri 2](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri)](https://tauri.app/)
[![Rust](https://img.shields.io/badge/Rust-Core-000000?logo=rust)](https://www.rust-lang.org/)
[![React](https://img.shields.io/badge/React%20%2B%20TypeScript-UI-149ECA?logo=react)](https://react.dev/)

**[Downloads](https://github.com/NMKato/KatoSync/releases) · [Architektur](docs/ARCHITECTURE.md) · [Sicherheit](#sicherheit-und-freigaben)**

<sub>Aus einem Mistral-orientierten Schulprojekt wurde eine plattformübergreifende Arbeitsumgebung für Projekte, lokale KI und mehrere Agenten.</sub>

</div>

---

## Vision

**KatoSync ist mehr als ein Chatfenster oder ein einzelner Coding-Agent.** Die Plattform soll den gesamten Arbeitszyklus zusammenführen: Projekt anlegen oder importieren, den tatsächlichen Stand ermitteln, Wissen für unterschiedliche Modelle aufbereiten, eine Aufgabe gezielt übergeben, Änderungen prüfen und später geräteübergreifend fortsetzen. Das geplante **SmartMesh** macht mehrere autorisierte Geräte zu einem intelligenten Netzwerk für Projektkontext, lokale KI und verteilte Aufgaben.

**Kato AI** bezeichnet dabei unsere lokale Intelligenzschicht: Modell-Runtime, Kontext- und Memory-Anbindung und zukünftiges Tool-Routing. Ein konkretes Foundation-Modell ist austauschbare Laufzeitkomponente, nicht die Identität des Produkts. Mistral bleibt eine mögliche externe Integration und ist nicht länger das Zentrum der Architektur.

## Stand: Dezember 2026

| Version | Plattform | Stand |
| :-- | :-- | :-- |
| **2.0 Beta 29** | macOS | [als Download verfügbar](https://github.com/NMKato/KatoSync/releases) |
| **4.0** | macOS und Windows | private Erprobung; Quellcode in diesem Repo, noch kein Download |

Am 15. Dezember 2026 haben sich ein Mac und ein Windows-Rechner in der 4.0 über Tailscale gekoppelt. Beide Seiten haben den Code persönlich verglichen, und nach einem Neustart stellte Windows die Verbindung selbst wieder her. Im lokalen WLAN lief der Test in ein Zeitlimit. Der Dauertest steht noch aus.

## Was KatoSync zusammenbringt

| Bereich | Funktionen | Stand |
| :-- | :-- | :-- |
| **Agent Sync & Live-Monitor** | Codex und Claude anbinden, lokale Modelle über Ollama oder LM Studio nutzen, Aufgaben und Läufe verfolgen | Beta |
| **Local Control** | strukturierte lokale Aufträge über Inbox und Outbox, mit Protokoll | Beta |
| **Projektregister** | Projekte registrieren, Git-Stand lesen, Abweichungen zwischen Dokumentation und Code erkennen | 4.0 |
| **Projektwissen (Memory Fabric)** | projektgebundenes Wissen lokal durchsuchen, Ansicht für Obsidian | 4.0 |
| **Kato AI / Local Brain** | eigene lokale Modell-Runtime, Chat mit Bildauswertung, auf macOS Diktat ohne Cloud | 4.0, braucht genug freien Arbeitsspeicher |
| **SmartMesh** | eigene Geräte finden, mit Codeabgleich koppeln, verschlüsselt verbinden | 4.0, private Erprobung |
| **MCP-Connector** | Chat-Programme wie ChatGPT erreichen freigegebene Geräte über einen eigenen Zugang | im Aufbau, bisher nur ein Verbindungstest |
| **Sichere autonome Zusammenarbeit** | eigener Worktree je Auftrag, ein Schreiber pro Projekt, Freigaben in Stufen | offen, [Issue #76](https://github.com/NMKato/KatoSync/issues/76) |

**Wichtig:** „4.0“ heißt, dass der Code hier liegt, nicht dass er im Download steckt. Unbeaufsichtigtes Schreiben von Code bleibt ausdrücklich gesperrt.

## Architektur

```mermaid
flowchart TD
    A["KatoSync Desktop · Tauri / Rust / React"] --> B["Projektregister"]
    B --> C["Projektstand · Kontextpaket"]
    C --> D["Freigabe & Ausführungssteuerung"]
    D --> E["Codex CLI"]
    D --> F["Claude Code CLI"]
    D --> G["Kato AI · lokales Modell"]
    D --> H["Local Control"]
    E --> K["Aufgaben / Git / Checkpoints"]
    F --> K
    H --> K
    K --> L["Tests & Review"]
    L --> M["PR / Veröffentlichung nur nach separater Freigabe"]
    N["Optionale Konten / Cloud-Dienste"] -. "bewusste Anmeldung / Datenfreigabe" .-> A
```

Der Desktop-Kern basiert auf **Tauri 2 und Rust**, das Frontend auf **React und TypeScript**. Das Architekturziel ist **lokal zuerst und anbieterneutral**: Lokale Arbeitsdaten bleiben standardmäßig auf dem Gerät; Cloud- und Drittanbieterzugriffe benötigen passende Konten, Konfiguration und Freigaben. Externe Modellanbieter können eigene Abonnements, API-Kosten und Datenverarbeitung mitbringen. Mehr dazu in der [Architektur-Übersicht](docs/ARCHITECTURE.md).

### So soll sich die Arbeit anfühlen

1. **Projekt öffnen:** Bestehendes Repository registrieren oder ein neues Projekt sicher anlegen.
2. **Kontext verstehen:** Aktuellen Git-Stand, relevante Dateien, Regeln und den letzten Checkpoint zusammenstellen.
3. **Agent wählen:** Codex, Claude, Kato AI oder eine andere unterstützte lokale Schnittstelle.
4. **Arbeit freigeben:** Dateien, Netzwerkzugriffe und Schreibumfang vorab begrenzen.
5. **Ergebnis prüfen:** Tests, Herkunft, Änderungen und Übergabestatus nachvollziehen.
6. **Fortsetzen:** Projekt später auf demselben oder perspektivisch einem anderen Gerät weiterführen.

Das ist der **Zielablauf**. Das Anlegen neuer Projekte und die Schritte 4 bis 6 sind noch nicht vollständig umgesetzt.

## Kato AI: die lokale Intelligenz

Kato AI kombiniert eine austauschbare lokale Modell-Runtime mit Status-, Speicher- und künftig Kontext- und Werkzeugfunktionen. Die lokale Ausführung ist unabhängig davon, ob Codex oder Claude angemeldet sind. Ein laufendes Modell kann beim Neustart der Oberfläche wiedererkannt werden. Fremde Modellprozesse werden nicht automatisch beendet.

Auf einem Mac mit **M2 Pro** lief die lokale Inferenz bereits mit **Metal**. Reicht der freie Arbeitsspeicher nicht, startet das Modell nicht. Eine mitgelieferte GPU-Beschleunigung unter Windows ist noch nicht nachgewiesen.

## SmartMesh: Geräte gemeinsam nutzen

> **Private Erprobung:** Geräteauswahl und verschlüsselte Verbindung sind im Code. Git-Übergabe, automatische Aufgabenverteilung und Schreibausführung sind Ziele und brauchen eigene Sicherheitsabnahmen ([Issue #76](https://github.com/NMKato/KatoSync/issues/76)).

**Eine Installation, ein intelligenter Node. Mehrere autorisierte Installationen, ein koordinierter Projektarbeitsraum.** Jeder Node erhält eine dauerhafte, widerrufbare Geräteidentität und einen Namen, den du ändern kannst.

```mermaid
flowchart TD
    A["Node A · Koordinator"] --> R{"SmartMesh: Was wird benötigt?"}
    R -->|"Repository / Git-Deltas"| G["Freigegebener Git-Remote · Feature-Branch"]
    G -->|"Fetch + SHA-Prüfung"| B["Node B · Builder"]
    R -->|"Einzeldatei / Artefakt"| P["Verschlüsselter Direkttransfer LAN / P2P"]
    P --> C["Node C · Windows / Operator"]
    P -. "Nur bei Bedarf · Quoten" .-> X["Cloud-Relay"]
    A -. "Nur Metadaten / Signalisierung" .-> S["Optionales KatoSync Control Plane"]
    B -. "Status / Checkpoints" .-> S
    C -. "Status / Checkpoints" .-> S
```

### Git zuerst, statt ganze Repositories durchs Netz zu kopieren

Für ein **bestehendes, genehmigtes Git-Projekt** ist Git normalerweise der effizienteste Austauschweg: Ein berechtigter Node erstellt nach der erforderlichen Arbeitsfreigabe einen überprüften Commit auf einem **separaten Feature-Branch**. Andere berechtigte Nodes holen mit ihren **eigenen** Git-Zugängen nur die benötigten Objekte und prüfen Commit-SHA, Branch und Projektkontext. Ein geschützter Hauptzweig wird nicht automatisch verändert; Push, Merge und Veröffentlichung haben gesonderte Freigaben.

Für **einzelne genehmigte Dateien, Artefakte oder private lokale Projekte** wird vorzugsweise direkt verschlüsselt übertragen: zuerst LAN oder WLAN, dann eine direkte Internetverbindung, erst bei Bedarf ein Relay.

**Nodes koordinieren Berechtigungen, nicht Geheimnisse:** Fehlt ein Zugang, fragt KatoSync nach einer ordentlichen Autorisierung. **Keine Weitergabe von Git-Tokens, privaten SSH-Schlüsseln, Passwörtern oder Provider-Sitzungen von Gerät zu Gerät.**

### Leistung intelligent verteilen

SmartMesh soll später CPU, **freien** Arbeitsspeicher, GPU, Toolchains, Last und Akkustand berücksichtigen. Damit kann ein Rechner mit GPU eine lokale Modellanfrage, ein Mac den Xcode-Build und Windows eine plattformspezifische Prüfung übernehmen. **Mehrere Computer bilden dadurch aber keinen gemeinsamen RAM- oder VRAM-Speicher.** Die automatische Planung über mehrere Geräte ist noch offen.

## Sicherheit und Freigaben

KatoSync soll **nachweisbare technische Freigaben** bieten, nicht nur freundliche Regeln in einem KI-Prompt. Deshalb bleiben folgende Grenzen sichtbar:

- Ein Regeltext oder ein „Auto“-Schalter verleiht **keine** Schreib-, Shell-, Netzwerk- oder Veröffentlichungserlaubnis.
- Die Anmeldung am Konto macht ein Gerät noch nicht vertrauenswürdig. Jede Kopplung braucht den persönlichen Codeabgleich.
- Bestehende lokale Runner sind **noch nicht** vollständig auf isolierte Task-Worktrees mit nur einem Schreiber umgestellt.
- Projektkontext, private Dokumente, Zugangsdaten und Provider-Berechtigungen werden nicht pauschal an andere Modelle übertragen.
- Produktive Systeme, automatische Merges und unbeaufsichtigte Schreibaufgaben erhalten erst nach einer unabhängigen Sicherheitsabnahme eine Freigabe.

Schwachstellen bitte vertraulich melden, siehe [SECURITY.md](SECURITY.md). Bitte die Beta nicht als unbeaufsichtigten Agenten mit uneingeschränkten Systemrechten einsetzen.

## Installation und Entwicklung

**Für Nutzer:** macOS-Builds gibt es unter [GitHub Releases](https://github.com/NMKato/KatoSync/releases). Prüfe bei jedem Download Version, Plattform und Release-Hinweise. Ein Windows-Installer ist noch nicht verfügbar.

**Für Entwickler** (Node.js, Rust und native Tauri-Voraussetzungen erforderlich):

```bash
git clone https://github.com/NMKato/KatoSync.git
cd KatoSync
npm ci
npm run dev
# Native Desktop-Entwicklung:
npm run tauri dev
# Prüfungen:
npm run typecheck
npm test
npm run build
```

Jeder Pull Request mit Codeänderungen durchläuft automatische Prüfungen für Abhängigkeiten, Web und Windows, Änderungen am nativen Teil zusätzlich auf macOS. Ein eigener Build ist nicht gleichbedeutend mit einem signierten offiziellen Installer.

**Datenbank-Dateien** unter `supabase/` sind Kopien für Tests und werden niemals von hier angewendet, siehe [supabase/README.md](supabase/README.md).

## Community, Konten und geplante Dienste

Die **lokale Nutzung und selbst betriebene Infrastruktur** sollen vom optionalen verwalteten KatoOS-Dienst getrennt sein. **Tarife, Preise, Gratis-Kontingente und Hosted-AI-Nutzung sind noch nicht beschlossen oder zugesichert.** Externe KI-Abos und API-Tarife können separat anfallen.

**Quellcode und Lizenz:** Dieses Repository ist öffentlich einsehbar, hat aber noch **keine Open-Source-Lizenz**. Nutzungs-, Änderungs- und Weitergaberechte werden vor einem Open-Source-Release durch eine Lizenz geklärt. Bis dahin gilt [CONTRIBUTING.md](CONTRIBUTING.md).

## Roadmap zur 4.0

- [x] Lokaler Runner, Agent Sync und Local Control als technische Basis
- [x] Projektregister und Kontextpaket
- [x] Kopplung zwischen macOS und Windows mit Codeabgleich
- [ ] MCP-Connector mit echten Gerätewerkzeugen
- [ ] [Isolierte Worktrees, Freigaben in Stufen und nur ein Schreiber pro Projekt](https://github.com/NMKato/KatoSync/issues/76)
- [ ] SmartMesh im Dauertest: Ruhezustand, Widerruf, lokales Netz
- [ ] Durchgehender Test: Projekt, freigegebener Agentenwechsel, Änderung, Checkpoint, unabhängige Tests
- [ ] Signierte Installer für macOS und Windows mit automatischen Updates
- [ ] Neue Screenshots, Demo-Video und eindeutig definierte Lizenz

## Herkunft des Projekts

KatoSync begann als **Schulprojekt rund um Mistral und die Übergabe von KI-Aufgaben an lokale Runner**. Daraus entwickelte sich eine größere Vision: **ein gemeinsames Betriebssystem für projektbezogene KI-Arbeit**, das Werkzeuge, Modelle und Rechner koordinieren soll, ohne die Kontrolle über Code, Daten und Kosten aufzugeben.

---

<details>
<summary><strong>English summary</strong></summary>

**KatoSync** is a local-first desktop app for macOS and Windows, built with Tauri, Rust, React and TypeScript. It brings a project registry, project knowledge, Codex and Claude runners and a local **Kato AI** runtime into one interface. **SmartMesh** pairs your own devices after a personal code comparison and connects them over an encrypted channel. Nodes do not share raw credentials or pool physical RAM or VRAM.

Version 2.0 Beta 29 is available for macOS. Version 4.0 is in private testing on macOS and Windows; its source is in this repository, but there is no download yet. Unattended code-writing stays blocked until isolated worktrees, scoped permissions and a single-writer lease have been reviewed independently. No pricing or service entitlements are promised, and the repository license has not been finalized.

</details>

<div align="center">
<sub>Ein Projekt von <strong>KatoOS / NMKato Solutions</strong> · Dezember 2026</sub>
</div>
