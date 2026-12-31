---
title: Schnellstart
description: PrivaSync in etwa fünf Minuten mit Docker Compose starten.
sidebar:
  order: 3
---

Du brauchst einen Linux-Host (oder einen beliebigen Rechner) mit Docker und dem Docker-Compose-Plugin. Am Ende läuft ein Server auf `localhost`; für ein öffentliches Setup geht es im Handbuch [Administration](../../admin/installation/) weiter.

## 1. Dateien holen

Hole dir [`docker-compose.yml`](https://github.com/priva-sync/priva-sync/blob/main/docker-compose.yml) und [`.env.example`](https://github.com/priva-sync/priva-sync/blob/main/.env.example) aus dem Repository. Ersetze in der `docker-compose.yml` den `build:`-Block des Dienstes `server` durch das veröffentlichte Image:

```yaml
image: ghcr.io/priva-sync/privasync-server:latest
```

Statt `latest` kannst du eine Version festschreiben. Alle Versionen stehen unter [Releases](https://github.com/priva-sync/priva-sync/releases).

## 2. `.env`-Datei anlegen

Kopiere `.env.example` nach `.env` und setze die beiden Pflichtvariablen:

| Variable | Beschreibung |
| --- | --- |
| `DB_PASSWORD` | Passwort der PostgreSQL-Datenbank |
| `JWT_SECRET` | Geheimnis zum Signieren von Tokens, mindestens 32 Zeichen |

```bash
cp .env.example .env
# Geheimnis erzeugen und in .env als JWT_SECRET eintragen
openssl rand -hex 32
```

## 3. Datenverzeichnisse vorbereiten und starten

Der Container läuft als fester Non-root-Nutzer 10001, deshalb müssen die Verzeichnisse ihm gehören:

```bash
mkdir -p ./data ./config && chown -R 10001:10001 ./data ./config
docker compose up -d
```

Web-Oberfläche und REST-API laufen jetzt auf `http://localhost:8080`, WebDAV auf Port `8081`. Prüfe den Health-Endpunkt:

```bash
curl http://localhost:8080/healthz
```

## 4. Desktop-Client installieren

Lade den Client für dein System von der Seite [Releases](https://github.com/priva-sync/priva-sync/releases/latest):

- **Windows (x86_64):** `privasync-windows-x86_64-setup.exe`
- **Linux (x86_64):** `privasync-linux-x86_64.AppImage` (ausführbar machen und starten)
- **macOS (Apple Silicon / Intel):** `privasync-darwin-aarch64.dmg` / `privasync-darwin-x86_64.dmg`

Starte den Client, gib die URL deines Servers ein und melde dich an. Die Builds sind nicht mit einem kostenpflichtigen Code-Signing-Zertifikat signiert, deshalb warnt Windows SmartScreen beim ersten Start eventuell: wähle „Weitere Informationen", dann „Trotzdem ausführen". Die macOS-Builds sind nicht notarisiert: öffne die App per Rechtsklick und „Öffnen".

## Bevor du ihn öffentlich machst

:::caution[Wichtig]
- **Betreibe genau eine Serverinstanz.** `--scale server=2` wird nicht unterstützt ([ADR-0039](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0039-single-server-instance.md)).
- **Nutze HTTPS** über einen Reverse-Proxy und setze `BASE_URL` und `CORS_ORIGINS` auf deine öffentliche URL, zum Beispiel `https://sync.example.com`.
- **Hinter einem Reverse-Proxy `TRUSTED_PROXIES` setzen**, sonst verlieren Rate-Limit, Login-Sperre und Audit-Log ihre Aussagekraft.
:::

Einstellungen kommen aus Umgebungsvariablen oder aus einer eingebundenen `config/config.yaml`. Umgebungsvariablen haben das Format `PRIVASYNC_<SECTION>__<FIELD>`, mit **einem** Unterstrich nach `PRIVASYNC` und doppeltem Unterstrich zwischen den Ebenen. So wird aus `server.base_url` die Variable `PRIVASYNC_SERVER__BASE_URL`. Umgebungsvariablen gewinnen vor der Config-Datei.

## Wie es weitergeht

- [Installation](../../admin/installation/), [Konfiguration](../../admin/configuration/) und [Reverse-Proxy](../../admin/reverse-proxy/) im Detail
- [Die Web-Oberfläche](../../guide/web-interface/) für deine Nutzer
