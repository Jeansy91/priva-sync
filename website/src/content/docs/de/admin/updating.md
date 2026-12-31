---
title: Aktualisieren
description: So aktualisierst du das Server-Image und so ziehen die Desktop-Clients automatisch nach.
sidebar:
  order: 9
---

## Server aktualisieren

Lies zuerst die [Release Notes](https://github.com/priva-sync/priva-sync/releases), dann:

```bash
# take a backup first, see "Backup and restore"
docker compose pull
docker compose up -d
```

Der Server wendet Datenbank-Migrationen beim Start automatisch an. Beobachte das Log:

```bash
docker compose logs -f server
```

Prüfe das Ergebnis mit `curl -fsS http://localhost:8080/healthz` und sieh dir die Version auf der Seite **Statistiken** im Admin-Bereich an.

Wenn du eine Version festgelegt hast, ändere vor dem Pull den Tag in der `docker-compose.yml` (`ghcr.io/priva-sync/privasync-server:<version>`). Für den Produktivbetrieb empfehlen wir, Versionen festzulegen, damit Updates dann passieren, wenn du es entscheidest.

:::caution[Sichere vor dem Update]
Migrationen ändern das Datenbankschema, und ein Rollback auf ein älteres Server-Image funktioniert nach einer Migration nicht garantiert. Bewahre einen Datenbank-Dump von vor dem Update auf, siehe [Backup und Wiederherstellung](/priva-sync/de/admin/backup-and-restore/).
:::

:::note
Nur das neueste Release erhält Sicherheitskorrekturen. Halte den Server aktuell.
:::

Hinweise zu bestimmten Upgrades, etwa Änderungen am Besitzer des Datenverzeichnisses, stehen in den Release Notes. Wenn du eine Installation aus der Zeit aktualisierst, bevor der Container ohne Root-Rechte lief, führe einmalig `chown -R 10001:10001 ./data ./config` aus.

## Desktop-Clients

Desktop-Clients aktualisieren sich beim Start selbst. Der Server bietet nur die Client-Version an, die **zu seiner eigenen Version passt**:

1. Auf GitHub erscheint ein neues Release mit den Installern und signierten Update-Paketen für Windows, macOS und Linux.
2. Du aktualisierst das Server-Image auf diese Version.
3. Beim Start fragt ein Client den Server nach Updates. Der Server verweist ihn direkt auf die passenden Release-Assets auf GitHub.
4. Der Client prüft die kryptografische Signatur des Updates, bevor er es installiert.

Was das für dich bedeutet:

- Mit einem aktuellen Server rollst du Client-Updates aus. Du musst nichts hochladen oder importieren und nichts konfigurieren.
- Clients wechseln nie auf eine neuere Version als der Server und führen auch kein Downgrade durch.
- Der Server-Host braucht keinen Zugriff auf GitHub, jeder Client aber schon, weil die Downloads direkt von den Release-Assets auf GitHub kommen.
- Ein lokal gebautes Server-Image enthält kein Client-Manifest und bietet deshalb keine Updates an. Verwende das veröffentlichte Image.

## Clients erstmalig installieren

Verweise deine Nutzer auf die Release-Assets auf der [Releases-Seite](https://github.com/priva-sync/priva-sync/releases) (Windows-Installer, Linux-AppImage, macOS-Disk-Images). PrivaSync verwendet keine kostenpflichtigen Code-Signing-Zertifikate. Deshalb zeigen Windows SmartScreen oder macOS Gatekeeper beim ersten Start unter Umständen eine Warnung. Unter Windows wählst du **Weitere Informationen** und dann **Trotzdem ausführen**. Unter macOS klickst du mit der rechten Maustaste auf die App und wählst **Öffnen**. Die automatischen Updates werden separat über die Update-Signatur geprüft.

Die Schritte für Nutzer stehen im [Schnellstart](/priva-sync/de/getting-started/quick-start/).
