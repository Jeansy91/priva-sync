---
title: Voraussetzungen
description: Was du brauchst, bevor du PrivaSync auf einem eigenen Server installierst.
sidebar:
  order: 1
---

PrivaSync besteht aus einem einzelnen Go-Server und einer PostgreSQL-Datenbank. Es läuft problemlos auf einem kleinen VPS, einem Heimserver oder einem NAS, das Docker ausführen kann.

## Server

| Komponente | Anforderung |
| --- | --- |
| Betriebssystem | Jeder Linux-Host, auf dem Docker läuft. Das veröffentlichte Image wird für `linux/amd64` gebaut. |
| Container-Laufzeit | Docker Engine mit dem Compose-Plugin (`docker compose`). |
| Datenbank | PostgreSQL. Die Referenz-`docker-compose.yml` verwendet `postgres:16-alpine`. |
| Speicherplatz | Genug Platz für deine Dateien **und** den Papierkorb (gelöschte Dateien zählen zum Kontingent des Besitzers), Thumbnails und temporäre Upload-Chunks. Rechne damit, dass das Datenverzeichnis den meisten Platz belegt. |
| RAM / CPU | Es gibt kein festes Minimum. Der Server streamt Dateien, statt sie zu puffern. Für eine Handvoll Nutzer reicht deshalb eine kleine Instanz. |

:::note
PrivaSync muss als **genau eine Server-Instanz** laufen. Download-Tokens, der Hub für Live-Updates und der Worker für die Mail-Outbox leben im Prozess selbst. Du kannst den Dienst `server` daher nicht auf mehr als ein Replikat skalieren. Siehe [Sicherheit](/priva-sync/de/admin/security/) und ADR-0039 im Repository.
:::

## Netzwerk

| Port | Zweck |
| --- | --- |
| `8080` | REST-API, Live-Updates (SSE) und Weboberfläche |
| `8081` | WebDAV (optional, für rclone, Dateimanager und ähnliche Clients) |

Beide Ports sprechen unverschlüsseltes HTTP. Stelle einen Reverse-Proxy mit TLS davor, siehe [Reverse-Proxy und HTTPS](/priva-sync/de/admin/reverse-proxy/).

## Domain und HTTPS

- Verwende einen eigenen Hostnamen wie `cloud.example.com`, der auf deinen Server zeigt.
- Betreibe PrivaSync immer über HTTPS. Login-Cookies werden als `Secure` markiert, sobald `BASE_URL` mit `https://` beginnt, und Passkeys (WebAuthn) sind an den Hostnamen aus `BASE_URL` gebunden.
- Lege deinen endgültigen Hostnamen fest, bevor Nutzer Passkeys registrieren. Eine spätere Änderung macht sie ungültig.

## Optionale Komponenten

- **SMTP-Server** für Einladungs-, Passwort-Reset- und Benachrichtigungsmails, siehe [E-Mail-Benachrichtigungen](/priva-sync/de/admin/email/). Ohne SMTP können neue Nutzer ihren Einladungslink nicht erhalten.
- **OnlyOffice-kompatibler Document Server**, um Office-Dokumente im Browser anzuzeigen und zu bearbeiten, siehe [Office-Dokumente](/priva-sync/de/admin/office/).

## Clients

Die Desktop-Clients (Windows, macOS, Linux) werden als Assets der [GitHub-Releases](https://github.com/priva-sync/priva-sync/releases) veröffentlicht. Für automatische Client-Updates muss jeder Client GitHub erreichen können. Der Server selbst braucht keinen Zugriff auf GitHub.

Nächster Schritt: [Installation](/priva-sync/de/admin/installation/).
