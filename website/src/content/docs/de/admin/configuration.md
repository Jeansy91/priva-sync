---
title: Konfigurationsreferenz
description: Alle Einstellungen des PrivaSync-Servers mit Umgebungsvariable, Standardwert und Bedeutung.
sidebar:
  order: 3
---

Der Server liest seine Einstellungen aus Umgebungsvariablen und optional aus einer `config.yaml`. Umgebungsvariablen haben Vorrang vor der Datei.

## So werden Einstellungen angewendet

- **Umgebungsvariablen** haben das Format `PRIVASYNC_<SECTION>__<FIELD>`: ein Unterstrich nach dem Präfix, zwei Unterstriche zwischen den Ebenen. Beispiel: `server.base_url` wird zu `PRIVASYNC_SERVER__BASE_URL`.
- **Konfigurationsdatei**: Der Server sucht `config.yaml` in `/config` und im Arbeitsverzeichnis. Die Compose-Datei hängt `./config` schreibgeschützt nach `/config` ein. Eine Vorlage liegt im Repository unter `apps/server/config.example.yaml`.
- **Compose-`.env`-Datei**: Die mitgelieferte `docker-compose.yml` bildet Kurznamen aus der `.env` (zum Beispiel `BASE_URL`) auf die `PRIVASYNC_...`-Variablen ab. Die Tabellen unten nennen beides. Ein Bindestrich bedeutet, dass es in der Compose-Datei keinen Kurznamen gibt. Setze dann die `PRIVASYNC_...`-Variable direkt (unter `environment:`) oder nutze die `config.yaml`.
- Zeitdauern verwenden die Go-Schreibweise, etwa `30s`, `15m` oder `720h`.

:::caution
Der Server prüft die Konfiguration beim Start und beendet sich mit einer Fehlermeldung, wenn etwas ungültig ist. Sieh nach Änderungen in `docker compose logs server` nach.
:::

## Pflichtangaben

| `.env`-Name | Variable | Standard | Beschreibung |
| --- | --- | --- | --- |
| `DB_PASSWORD` | (wird in `PRIVASYNC_DATABASE__URL` und für PostgreSQL verwendet) | keiner | Datenbankpasswort. Wähle einen starken Zufallswert. |
| - | `PRIVASYNC_DATABASE__URL` | keiner | PostgreSQL-Verbindungs-URL. Compose baut sie als `postgres://privasync:${DB_PASSWORD}@db:5432/privasync` zusammen. |
| `JWT_SECRET` | `PRIVASYNC_AUTH__JWT_SECRET` | keiner | Geheimnis zum Signieren von Tokens. Mindestens 32 Zeichen, darf nicht mit `changeme` oder `change_me` beginnen. Erzeugen mit `openssl rand -hex 32`. |

## Server

| `.env`-Name | Variable | Standard | Beschreibung |
| --- | --- | --- | --- |
| - | `PRIVASYNC_SERVER__HOST` | `0.0.0.0` | Adresse, an die die Listener gebunden werden. |
| - | `PRIVASYNC_SERVER__API_PORT` | `8080` | Port für die REST-API, Live-Updates und die Weboberfläche. |
| - | `PRIVASYNC_SERVER__WEBDAV_PORT` | `8081` | Port für WebDAV. |
| `BASE_URL` | `PRIVASYNC_SERVER__BASE_URL` | `http://localhost:8080` | Öffentliche URL des Servers. Wird für Links in E-Mails, Hostname und Origin der Passkeys (WebAuthn), Secure-Cookies und vom Document Server zum Abrufen von Dateien verwendet. Verwende `https://cloud.example.com`. |
| `CORS_ORIGINS` | `PRIVASYNC_SERVER__CORS_ORIGINS` | `http://localhost:8080` | Kommagetrennte Liste erlaubter Browser-Origins. Setze sie auf deine öffentliche URL. |
| `TRUSTED_PROXIES` | `PRIVASYNC_SERVER__TRUSTED_PROXIES` | leer | Kommagetrennte Netzwerke (CIDR) oder Adressen, deren `X-Forwarded-For`- und `X-Real-IP`-Header als vertrauenswürdig gelten. Leer bedeutet, dass kein Weiterleitungs-Header vertraut wird. Hinter einem Reverse-Proxy muss der Wert gesetzt sein, siehe [Reverse-Proxy und HTTPS](/priva-sync/de/admin/reverse-proxy/). Ein ungültiger Eintrag stoppt den Server beim Start. |
| - | `PRIVASYNC_SERVER__STATIC_PATH` | `/srv/web` im Image | Verzeichnis mit der gebauten Weboberfläche. Nicht ändern. |

## Datenbank

| `.env`-Name | Variable | Standard | Beschreibung |
| --- | --- | --- | --- |
| - | `PRIVASYNC_DATABASE__MAX_CONNS` | `20` | Maximale Größe des Verbindungspools. |
| - | `PRIVASYNC_DATABASE__MIN_CONNS` | `2` | Dauerhaft offen gehaltene Verbindungen. |
| - | `PRIVASYNC_DATABASE__CONN_MAX_LIFETIME` | `1h` | Maximale Lebensdauer einer Verbindung im Pool. |

## Speicher

| `.env`-Name | Variable | Standard | Beschreibung |
| --- | --- | --- | --- |
| - | `PRIVASYNC_STORAGE__DATA_PATH` | `/data` | Verzeichnis im Container, in dem Dateien und Metadaten liegen. Hänge hier ein persistentes Volume ein. |
| `MAX_UPLOAD_SIZE_MB` | `PRIVASYNC_STORAGE__MAX_UPLOAD_SIZE_MB` | `10240` | Upload-Limit pro Datei in MB (10 GB). |

## Authentifizierung und Sitzungen

| `.env`-Name | Variable | Standard | Beschreibung |
| --- | --- | --- | --- |
| `ACCESS_TOKEN_TTL` | `PRIVASYNC_AUTH__ACCESS_TOKEN_TTL` | `15m` | Lebensdauer eines Access-Tokens. |
| `REFRESH_TOKEN_TTL` | `PRIVASYNC_AUTH__REFRESH_TOKEN_TTL` | `720h` | Lebensdauer eines Refresh-Tokens (30 Tage). Sie bestimmt, wie lange ein Gerät angemeldet bleibt. |
| - | `PRIVASYNC_AUTH__REFRESH_ROTATION_GRACE` | `30s` | Wie lange ein soeben rotiertes Refresh-Token noch akzeptiert wird. Deckt parallele Refreshes eines Clients ab. `0` deaktiviert die Karenzzeit. |
| `TWO_FA_SESSION_TTL` | `PRIVASYNC_AUTH__TWO_FA_SESSION_TTL` | `5m` | Zeit, die nach der Passworteingabe für den zweiten Faktor bleibt. |
| - | `PRIVASYNC_AUTH__PASSKEY_CHALLENGE_TTL` | `2m` | Zeit, um einen Passkey-Vorgang abzuschließen. |
| `MAX_LOGIN_ATTEMPTS` | `PRIVASYNC_AUTH__MAX_LOGIN_ATTEMPTS` | `10` | Fehlgeschlagene Anmeldungen, bevor das Konto vorübergehend gesperrt wird. |
| `LOGIN_LOCKOUT_WINDOW` | `PRIVASYNC_AUTH__LOGIN_LOCKOUT_WINDOW` | `15m` | Zeitfenster, in dem fehlgeschlagene Anmeldungen gezählt werden. |
| `MAX_TWO_FA_ATTEMPTS` | `PRIVASYNC_AUTH__MAX_TWO_FA_ATTEMPTS` | `5` | Fehlgeschlagene TOTP- oder Backup-Code-Versuche pro Nutzer bis zur Sperre. Wird getrennt von den Anmeldungen gezählt. |
| `TWO_FA_LOCKOUT_WINDOW` | `PRIVASYNC_AUTH__TWO_FA_LOCKOUT_WINDOW` | `15m` | Zeitfenster für den Zähler des zweiten Faktors. |

## Synchronisation

| `.env`-Name | Variable | Standard | Beschreibung |
| --- | --- | --- | --- |
| `DELTA_THRESHOLD_MB` | `PRIVASYNC_SYNC__DELTA_THRESHOLD_MB` | `1` | Dateien oberhalb dieser Größe werden als Delta übertragen (nur geänderte Blöcke). |
| `BLOCK_SIZE_MB` | `PRIVASYNC_SYNC__BLOCK_SIZE_MB` | `1` | Blockgröße für die Delta-Berechnung. |

Die Standardwerte passen für fast jede Installation.

## E-Mail (SMTP)

Das Gesamtbild findest du unter [E-Mail-Benachrichtigungen](/priva-sync/de/admin/email/).

| `.env`-Name | Variable | Standard | Beschreibung |
| --- | --- | --- | --- |
| `SMTP_ENABLED` | `PRIVASYNC_SMTP__ENABLED` | `false` | Schaltet den Mailversand ein. Bei `false` werden keine Mails verschickt. |
| `SMTP_HOST` | `PRIVASYNC_SMTP__HOST` | leer | SMTP-Server. Pflicht, wenn aktiviert. |
| `SMTP_PORT` | `PRIVASYNC_SMTP__PORT` | `587` | SMTP-Port. |
| `SMTP_USER` | `PRIVASYNC_SMTP__USERNAME` | leer | SMTP-Benutzername. |
| `SMTP_PASSWORD` | `PRIVASYNC_SMTP__PASSWORD` | leer | SMTP-Passwort. |
| `SMTP_FROM_NAME` | `PRIVASYNC_SMTP__FROM_NAME` | `PrivaSync` in der Compose-Datei | Absendername. |
| `SMTP_FROM_EMAIL` | `PRIVASYNC_SMTP__FROM_EMAIL` | leer | Absenderadresse. Pflicht, wenn aktiviert. |
| `SMTP_TLS_MODE` | `PRIVASYNC_SMTP__TLS_MODE` | `starttls` | `none`, `starttls` (typischerweise Port 587) oder `tls` (implizites TLS, typischerweise Port 465). |

## Office-Dokumente (optional)

Siehe [Office-Dokumente](/priva-sync/de/admin/office/). Sind beide Werte leer, ist die Funktion aus. Wird nur einer der beiden gesetzt, stoppt der Server beim Start.

| `.env`-Name | Variable | Standard | Beschreibung |
| --- | --- | --- | --- |
| `DOCUMENT_SERVER_URL` | `PRIVASYNC_DOCUMENT_SERVER__URL` | leer | Basis-URL des Document Servers, ohne Pfad. |
| `DOCUMENT_SERVER_JWT_SECRET` | `PRIVASYNC_DOCUMENT_SERVER__JWT_SECRET` | leer | Geheimnis, das du dir mit dem Document Server teilst. Mindestens 32 Zeichen. Getrennt von `JWT_SECRET`. |

## Beispiel für `config.yaml`

```yaml
server:
  base_url: "https://cloud.example.com"
  cors_origins: ["https://cloud.example.com"]
  trusted_proxies: ["172.16.0.0/12"]

storage:
  max_upload_size_mb: 10240

auth:
  access_token_ttl: "15m"
  refresh_token_ttl: "720h"
```

Lege sie unter `./config/config.yaml` ab. Halte Geheimnisse (`jwt_secret`, `database.url`, SMTP-Passwort) in der `.env` und nicht in dieser Datei.
