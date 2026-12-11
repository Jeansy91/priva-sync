---
title: So funktioniert es
description: Die Architektur von PrivaSync aus Administratorsicht - Komponenten, Datenfluss und was wo gespeichert wird.
sidebar:
  order: 2
---

Diese Seite erklärt, was du betreibst und was wo liegt. Den vollständigen technischen Überblick findest du unter [Architektur](../../reference/architecture/).

## Die Komponenten

| Komponente | Technik | Aufgabe |
| --- | --- | --- |
| **Server** | Go, chi, PostgreSQL | REST-API, SSE-Live-Updates, WebDAV, Sync-Koordination. Liefert auch die Web-Oberfläche aus. |
| **Web-Oberfläche** | React, TypeScript | Durchsuchen, Hochladen, Suchen, Ansehen, Freigeben, Admin-Bereich. Wird vom Server ausgeliefert. |
| **Desktop-Client** | Tauri 2, Sync-Engine in Rust | Gleicht Ordner zwischen einem Rechner und dem Server ab. |
| **PostgreSQL** | PostgreSQL 16 | Index und Metadaten. |

```text
Desktop (Tauri) -+
Browser (React) -+-- REST + SSE --> Server (Go) --> PostgreSQL (Index, Metadaten)
rclone / WebDAV -+                       +--------> /data (Klartext-Dateien)
```

## Was wo gespeichert wird

- **`/data`** (eingebunden aus `./data`): die Dateien deiner Nutzer, als normale Dateien in der Ordnerstruktur, die sie sehen. Daneben liegen kleine Metadaten-Sidecars und die Server-Logs.
- **PostgreSQL**: Index, Metadaten, Benutzer, Freigaben, Kontingente, Audit-Log. Er macht alles schnell, die Dateien selbst liegen aber nicht darin. Sidecar-Dateien im Datenverzeichnis machen es möglich, den Datenbankstand neu aufzubauen.
- **`/config`** (optional, schreibgeschützt): eine `config.yaml`. Alles lässt sich auch über Umgebungsvariablen setzen.

:::caution
Sicherungen von `./data` enthalten Zugangsdaten: Die Sidecars unter `./data/users/` und `./data/shares/` enthalten Passwort-Hashes und Link-Tokens. Lege Backups verschlüsselt und mit eingeschränktem Zugriff ab.
:::

Sichere **beide**: das Datenverzeichnis und die Datenbank. Das Datenverzeichnis ist der Teil, den du dir nicht leisten kannst zu verlieren.

## Wie ein Sync abläuft

1. Ein Desktop-Client beobachtet seine Ordner mit einem Dateisystem-Watcher. Ein gechunkter, fortsetzbarer Voll-Walk fängt Änderungen auf, die passiert sind, während der Client offline war.
2. Änderungen werden in Chunks hochgeladen. Große Dateien nutzen Delta-Sync mit BLAKE3-Hashes, sodass nur geänderte Blöcke übertragen werden.
3. Der Server ist die einzige Wahrheit. Er orchestriert jeden Schreibvorgang (Upload, Verschieben, Löschen, Wiederherstellen) in einer Transaktion, prüft zuerst das Kontingent und hält das Ergebnis fest.
4. Andere Clients erfahren von Änderungen über eine SSE-Verbindung und holen sie aus einem geordneten Changes-Feed ab, mit einem Sequenz-Cursor statt Zeitstempeln.

Ein Verschieben wird an der Identität der Datei erkannt, nicht am Namen. So wird es nicht mit „löschen und neu hochladen" verwechselt.

## Konflikte verlieren keine Daten

Ändern zwei Clients gleichzeitig dieselbe Datei, gewinnt ein Schreibvorgang. Die unterlegene Fassung wird daneben als `<Name>.conflict-<Zeitstempel>.<Endung>` gespeichert und erscheint in der Web-Oberfläche, wo du beide Fassungen nebeneinander vergleichen und entscheiden kannst. Uploads mit identischem Inhalt gelten nicht als Konflikt.

## Kontingent und Papierkorb

Jeder Nutzer hat ein Speicherkontingent. Gelöschte Dateien landen im Papierkorb und **zählen weiter zum Kontingent**, bis der Papierkorb geleert wird, die 30-Tage-Bereinigung sie entfernt oder der Sync-Ordner gelöscht wird. Kontingente setzen Admins pro Nutzer. Wenn du SMTP konfigurierst, verschickt der Server E-Mails, sobald ein Nutzer 80 % und 95 % erreicht.

## Wege zu deinen Dateien

| Zugang | Port | Anmeldung |
| --- | --- | --- |
| Web-Oberfläche und REST-API | 8080 | Kontoanmeldung, optional TOTP oder Passkeys |
| WebDAV | 8081 | **Geräte-Passwörter** pro Gerät (das Kontopasswort funktioniert dort nicht) |
| Desktop-Client | 8080 | Kontoanmeldung mit erneuerbaren Tokens |

## Das Sicherheitsmodell in Kürze

- Kurzlebige Access-Tokens mit rotierendem Refresh-Token; optional TOTP und Passkeys.
- Rate-Limit und Login-Sperre. Hinter einem Reverse-Proxy setzt du `TRUSTED_PROXIES`, sonst erscheint jeder Nutzer als der Proxy.
- Der Container läuft als Non-root-Nutzer 10001.
- Client-Updates werden vor der Installation per Ed25519-Signatur geprüft.

## Betriebsfakten, die du kennen solltest

- **Nur eine Serverinstanz.** Tokens liegen im Prozessspeicher, der SSE-Hub ist prozesslokal und die Outbox hat einen einzigen Worker.
- **Der Server verteilt keine Client-Binaries selbst.** Er bietet die zu seiner Version passende Client-Version an und verweist den Updater auf das GitHub-Release.
- **Office-Bearbeitung (optional)** braucht einen separaten, OnlyOffice-kompatiblen Document-Server, den du selbst betreibst.

Bereit? Weiter mit dem [Schnellstart](../quick-start/).
