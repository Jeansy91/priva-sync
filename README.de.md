<p align="center"><a href="README.md">English</a> · <b>Deutsch</b></p>

<p align="center">
  <br>
  <img src="apps/web/public/logo.png" height="96" alt="PrivaSync">
</p>

<h1 align="center">PrivaSync</h1>

<h3 align="center">Deine Dateien. Dein Server. Immer synchron.</h3>

<p align="center">
  PrivaSync ist selbst gehostete Dateisynchronisation für Einzelpersonen und kleine Teams.<br>
  Der Server legt deine Dateien als ganz normale Dateien auf die Platte, Konflikte verlieren keine Arbeit<br>
  und unter Windows erscheinen Dateien erst beim Öffnen auf dem Rechner.
</p>

<p align="center">
  <a href="#server-in-fünf-minuten"><img src="docs/badges/server-de.svg" height="56" alt="Server selbst hosten: Docker-Image auf GHCR"></a>
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-windows-x86_64-setup.exe"><img src="docs/badges/windows-de.svg" height="56" alt="Windows-Client laden"></a>
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-darwin-aarch64.dmg"><img src="docs/badges/macos-de.svg" height="56" alt="macOS-Client laden"></a>
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-linux-x86_64.AppImage"><img src="docs/badges/linux-de.svg" height="56" alt="Linux-AppImage laden"></a>
</p>

<p align="center">
  <a href="https://jeansy91.github.io/priva-sync/de/">Website</a> ·
  <a href="https://jeansy91.github.io/priva-sync/de/admin/installation/">Handbuch</a> ·
  <a href="#installation">Installation</a> ·
  <a href="https://github.com/Jeansy91/priva-sync/releases">Releases</a> ·
  <a href="https://github.com/Jeansy91/priva-sync/issues">Fehler melden</a>
</p>

<p align="center">
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest"><img src="https://img.shields.io/github/v/release/Jeansy91/priva-sync?sort=semver&amp;style=flat&amp;label=release" alt="Neueste Version"></a>
  <a href="https://github.com/Jeansy91/priva-sync/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Jeansy91/priva-sync/ci.yml?branch=main&amp;style=flat&amp;label=CI" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/Jeansy91/priva-sync?style=flat" alt="Lizenz: AGPL-3.0"></a>
  <a href="https://ko-fi.com/jeansy91"><img src="https://img.shields.io/badge/support-Ko--fi-FF5E5B?style=flat&amp;logo=ko-fi&amp;logoColor=white" alt="Ko-fi"></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/files-dark.png">
    <img src="docs/images/files-light.png" width="800" alt="Die PrivaSync-Weboberfläche mit Ordnerbaum, Dateiliste und Detailleiste">
  </picture>
</p>

> [!NOTE]
> PrivaSync ist noch jung und wird aktiv weiterentwickelt. Wenn etwas nicht
> funktioniert, [melde es bitte](https://github.com/Jeansy91/priva-sync/issues).

## Was PrivaSync anders macht

<p align="center">
  <img src="docs/images/conflict-resolve.png" width="49%" alt="Ein Sync-Konflikt wird mit Gegenüberstellung beider Versionen gelöst">
  <img src="docs/images/files-grid-light.png" width="49%" alt="Dateien in der Rasteransicht mit Vorschaubildern">
</p>

**Ganz normale Dateien.** Der Server speichert deine Dateien als einfache Dateien auf der Platte, du kannst sie direkt auf dem Host ansehen. PostgreSQL hält nur den Index und die Metadaten und lässt sich aus dem Datenverzeichnis neu aufbauen.

**Konflikte verlieren keine Arbeit.** Nichts wird überschrieben: Die unterlegene Version bleibt als Kopie erhalten und lässt sich in der Weboberfläche auflösen. Korrektheit geht vor Geschwindigkeit.

**Dateien erst beim Öffnen.** Unter Windows erscheinen Dateien über Cloud-Files-Platzhalter im Explorer und werden erst heruntergeladen, wenn du sie brauchst.

**Nur das Nötige übertragen.** Delta-Sync mit BLAKE3 und Uploads in Teilen, die sich bei großen Dateien fortsetzen lassen. Die Sync-Engine ist eigens in Rust geschrieben.

## Für Admins

<p align="center">
  <img src="docs/images/admin-users.png" width="32%" alt="Benutzerverwaltung mit Speicherplatz-Kontingenten">
  <img src="docs/images/admin-devices.png" width="32%" alt="Registrierte Desktop-Clients">
  <img src="docs/images/audit-log.png" width="32%" alt="Audit-Log">
</p>

**Ein Docker-Compose-Stack.** Server (mit Weboberfläche) und PostgreSQL, fertig als Image auf der GitHub Container Registry.

**Alles im Blick.** Benutzer und Kontingente, Audit-Log, Geräte und Hintergrundjobs gibt es im Admin-Bereich. E-Mail-Benachrichtigungen laufen optional über deinen eigenen SMTP-Server.

**Clients, die zum Server passen.** Die Desktop-Clients aktualisieren sich selbst mit signierten Updates, und der Server bietet immer die Client-Version an, die zu seiner eigenen passt.

## Für alle, die es nutzen

<p align="center">
  <img src="docs/images/shares.png" width="49%" alt="Freigaben für Benutzer und öffentliche Links">
  <img src="docs/images/trash.png" width="49%" alt="Papierkorb mit Speicherverbrauch">
</p>

- **Weboberfläche** zum Durchsuchen, Hochladen, Suchen, Ansehen und Verwalten von Dateien, auf Deutsch und Englisch
- **Teilen** per öffentlichem Link (optional mit Passwort und Ablaufdatum) oder mit anderen Benutzern (lesen oder lesen und schreiben)
- **Papierkorb** mit Wiederherstellen, der aufs Kontingent angerechnet wird
- **Office-Dokumente** ansehen und bearbeiten über einen externen, OnlyOffice-kompatiblen Dokumentenserver (optional)
- **WebDAV** für rclone, den Windows-Explorer und andere Clients, mit Passwörtern pro Gerät
- **Sicherer Login** mit TOTP-Zwei-Faktor-Authentifizierung (mit Backup-Codes) oder Passkeys (WebAuthn)

## Das Kleingedruckte

- Der Server läuft als fester Nicht-root-Benutzer (10001) im Container
- Die Sync-Engine des Desktop-Clients ist eigens in Rust geschrieben
- Der Server liefert Weboberfläche, REST-API (mit Live-Updates per SSE) und WebDAV aus
- Die technische Dokumentation im Repository ist auf Deutsch, Code-Kommentare sind englisch

## Voraussetzungen

| | |
|---|---|
| Server | Linux-Host mit Docker Engine und Compose-Plugin (das Image gibt es für `linux/amd64`). PostgreSQL ist in der mitgelieferten Compose-Datei enthalten. |
| Windows | Windows 10 oder 11, x64 (Platzhalterdateien brauchen Windows 10 ab Version 1709) |
| macOS | Apple Silicon oder Intel |
| Linux | x64, als AppImage |

## Installation

### Server in fünf Minuten

Zu jedem Release gibt es ein fertiges Server-Image samt Weboberfläche auf der GitHub Container Registry: `ghcr.io/jeansy91/privasync-server`.

1. Hol dir [`docker-compose.yml`](docker-compose.yml) und [`.env.example`](.env.example) aus diesem Repository und ersetze den `build:`-Block des Dienstes `server` durch das veröffentlichte Image:

   ```yaml
   image: ghcr.io/jeansy91/privasync-server:latest
   ```

   Statt `latest` kannst du eine Version festlegen. Alle Versionen stehen unter [Releases](https://github.com/Jeansy91/priva-sync/releases).

2. Lege aus `.env.example` eine `.env`-Datei an und setze die beiden Pflichtvariablen:

   | Variable | Beschreibung |
   |---|---|
   | `DB_PASSWORD` | Passwort der PostgreSQL-Datenbank |
   | `JWT_SECRET` | Geheimnis zum Signieren von Tokens, mindestens 32 Zeichen (`openssl rand -hex 32`) |

3. Bereite die Datenverzeichnisse vor und starte den Stack. Der Container läuft als fester Nicht-root-Benutzer 10001:

   ```bash
   mkdir -p ./data ./config && chown -R 10001:10001 ./data ./config
   docker compose up -d
   ```

Weboberfläche und REST-API laufen auf `http://localhost:8080`, WebDAV auf Port `8081`. Setze `BASE_URL` und `CORS_ORIGINS` auf die öffentliche URL deiner Instanz, zum Beispiel `https://sync.example.com`, und betreibe PrivaSync hinter einem Reverse-Proxy, der TLS terminiert.

> [!WARNING]
> **Betreibe genau eine Serverinstanz.** `--scale server=2` wird nicht unterstützt: Tokens liegen im Arbeitsspeicher des Prozesses, der SSE-Hub ist prozesslokal und die Outbox setzt auf einen einzigen Worker. Eine zweite Instanz führt zu kaputten Downloads, fehlenden Live-Updates und doppelten E-Mails. Siehe [ADR-0039](docs/adr/0039-single-server-instance.md).

> [!IMPORTANT]
> **Hinter einem Reverse-Proxy musst du `TRUSTED_PROXIES` setzen.** Sonst sieht der Server alle Benutzer unter der Adresse des Proxys, und Ratenbegrenzung, Login-Sperre und Audit-Log verlieren ihren Sinn.

Einstellungen kommen aus Umgebungsvariablen oder einer eingebundenen `config/config.yaml` (Vorlage: [`apps/server/config.example.yaml`](apps/server/config.example.yaml)). Umgebungsvariablen haben Vorrang vor der Konfigurationsdatei.
Mehr zu Konfiguration, Reverse-Proxy, Backup und Updates steht im Handbuch:
[Installation](https://jeansy91.github.io/priva-sync/de/admin/installation/),
[Konfiguration](https://jeansy91.github.io/priva-sync/de/admin/configuration/),
[Reverse-Proxy](https://jeansy91.github.io/priva-sync/de/admin/reverse-proxy/),
[Backup und Wiederherstellung](https://jeansy91.github.io/priva-sync/de/admin/backup-and-restore/),
[Updates](https://jeansy91.github.io/priva-sync/de/admin/updating/).
Die Variante im Repository ist [docs/deployment.md](docs/deployment.md).

### Desktop-Client

<p>
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-windows-x86_64-setup.exe"><img src="docs/badges/windows-de.svg" height="56" alt="Windows-Client laden"></a>
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-darwin-aarch64.dmg"><img src="docs/badges/macos-de.svg" height="56" alt="macOS-Client laden"></a>
  <a href="https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-linux-x86_64.AppImage"><img src="docs/badges/linux-de.svg" height="56" alt="Linux-AppImage laden"></a>
</p>

Starte den Client, gib die URL deines Servers ein und melde dich an. Auf Intel-Macs nimmst du [`privasync-darwin-x86_64.dmg`](https://github.com/Jeansy91/priva-sync/releases/latest/download/privasync-darwin-x86_64.dmg). Unter Linux machst du das AppImage ausführbar und startest es. Alle Versionen stehen auf der [Releases-Seite](https://github.com/Jeansy91/priva-sync/releases). Danach aktualisiert sich der Client selbst: Dein Server bietet die Client-Version an, die zu seiner eigenen passt, und verweist den Updater auf das GitHub-Release. Das funktioniert nur, solange das GitHub-Repository öffentlich ist, weil die Downloads anonym sind.

<details>
<summary><b>Erster Start, Signaturen und Updates</b></summary>

Die Builds sind nicht mit einem bezahlten Code-Signing-Zertifikat signiert, deshalb warnt Windows SmartScreen beim ersten Start eventuell: Wähle "Weitere Informationen", dann "Trotzdem ausführen". Die macOS-Builds sind auch nicht notarisiert: Öffne die App per Rechtsklick und "Öffnen". Updates werden vor der Installation mit einer Ed25519-Signatur geprüft. Hintergrund steht in [docs/releasing.md](docs/releasing.md).

</details>

## Aus dem Quellcode bauen

Voraussetzungen: Go, Node.js mit pnpm, die Rust-Toolchain (für den Desktop-Client) und PostgreSQL.

```bash
pnpm install
cp .env.example .env     # DB_HOST, DB_PASSWORD und JWT_SECRET setzen
make dev-server          # Go-Server
make dev-web             # Vite-Entwicklungsserver
pnpm --filter @privasync/desktop tauri dev
```

Die Tests laufen mit `make test-server`, `pnpm --filter @privasync/web test`, `pnpm --filter @privasync/desktop test` und `cd apps/desktop/src-tauri && cargo test`. `make help` listet alle Ziele auf. Die ganze Anleitung samt Coverage-Schranken steht in [docs/development.md](docs/development.md).

## Dokumentation

- [Handbuch und Website](https://jeansy91.github.io/priva-sync/de/): Installation, Betrieb und Bedienung, auf Englisch und Deutsch
- [Dokumentationsübersicht](docs/README.md), [Architekturüberblick](docs/architecture.md) und [Spezifikation](SPEC.md)
- [Architekturentscheidungen (ADRs)](docs/adr/README.md): **Design-Entscheidungen und ihre Begründungen stehen hier, ein Eintrag pro Entscheidung**
- [Betrieb](docs/deployment.md), [Entwicklung](docs/development.md) und [Releases](docs/releasing.md), [Glossar](docs/glossary.md)

Die technische Dokumentation im Repository ist auf Deutsch, Code-Kommentare sind englisch.

## So entsteht PrivaSync

PrivaSync ist ein Hobbyprojekt, und ich will offen sagen, was das heißt: Fast der gesamte Code, die Tests und die Dokumentation entstehen zusammen mit [Claude Code](https://claude.com/claude-code), dem Coding-Assistenten von Anthropic. Jeder Commit, an dem er mitgearbeitet hat, trägt eine `Co-Authored-By`-Zeile.

Ich entscheide, was PrivaSync kann und wie es sich anfühlt, prüfe die Änderungen und teste sie. Dazu läuft jede Änderung in der CI durch Tests und Security-Scans, und Releases baut ausschließlich GitHub aus dem öffentlichen Quellcode.

PrivaSync selbst hat keine KI-Funktionen und schickt nichts an KI-Dienste. KI macht Fehler, und ich auch. Wenn dir etwas komisch vorkommt, [sag mir Bescheid](https://github.com/Jeansy91/priva-sync/issues).

## Mitmachen

Fehlerberichte, Ideen, Pull Requests und Übersetzungen sind willkommen. Lies bitte zuerst [CONTRIBUTING.md](CONTRIBUTING.md).

## Sicherheit

Melde Sicherheitslücken bitte privat und nicht in einem öffentlichen Issue. Details stehen in [SECURITY.md](SECURITY.md).

## Unterstützen

Ein [Stern auf GitHub](https://github.com/Jeansy91/priva-sync) kostet einen Klick und hilft anderen, PrivaSync zu finden. Wenn dir das Projekt gefällt, kannst du die Entwicklung auf Ko-fi unterstützen.

<a href="https://ko-fi.com/jeansy91"><img src="docs/badges/kofi-de.svg" height="56" alt="Kaffee spendieren auf Ko-fi"></a>

## Lizenz

PrivaSync ist freie Software unter der [GNU Affero General Public License v3.0](LICENSE). Wenn du eine veränderte Version für andere betreibst, zum Beispiel als gehosteten Dienst, musst du ihnen deinen geänderten Quellcode anbieten.
