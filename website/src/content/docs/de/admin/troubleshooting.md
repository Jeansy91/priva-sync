---
title: Fehlerbehebung
description: Wo du Logs findest und wie du die häufigsten Probleme löst.
sidebar:
  order: 11
---

## Health-Check

```bash
curl -fsS http://localhost:8080/healthz
```

Der Server antwortet mit `ok` und HTTP 200. Die Compose-Datei nutzt denselben Endpunkt als Health-Check des Containers. `docker compose ps` zeigt, ob der Server `healthy` ist.

## Logs

**Server.** Logs gehen auf die Standardausgabe und werden zusätzlich in tägliche Dateien geschrieben:

```bash
docker compose logs -f server          # live
ls ./data/.logs/                        # server-YYYY-MM-DD.log
```

**Desktop-Client.** Der Client schreibt eine rotierende Logdatei, eine pro Tag, die sieben Tage aufbewahrt wird. Sie enthält Dateipfade, Ordnernamen und Serveradressen. Sieh sie also durch, bevor du sie weitergibst.

| Betriebssystem | Ordner |
| --- | --- |
| Windows | `%LOCALAPPDATA%\io.github.jeansy91.privasync\logs` |
| macOS | `~/Library/Logs/io.github.jeansy91.privasync` |
| Linux | `$XDG_DATA_HOME/io.github.jeansy91.privasync/logs`, meist `~/.local/share/io.github.jeansy91.privasync/logs` |

Standardmäßig enthält die Datei Meldungen ab Stufe `info`. Für einen Fehlerbericht mit mehr Details startest du den Client mit der Umgebungsvariable `PRIVASYNC_LOG=privasync=debug,warn`.

## Häufige Probleme

### Der Server startet nicht

Lies `docker compose logs server`. Typische Ursachen:

- `auth.jwt_secret is required`, `must be at least 32 characters` oder `must not be a placeholder value`: Setze ein echtes `JWT_SECRET`.
- `database.url is required` oder die Datenbankverbindung scheitert: Prüfe `DB_PASSWORD` und ob der Container `db` gesund ist. Beachte, dass eine spätere Änderung von `DB_PASSWORD` das Passwort eines bestehenden Datenbank-Volumes nicht ändert.
- `server.trusted_proxies`: Ein Eintrag ist keine gültige CIDR- oder IP-Adresse.
- `document_server.url and document_server.jwt_secret must both be set or both be empty`.
- `smtp.host is required when smtp.enabled=true` oder ein ungültiger `smtp.tls_mode`.

### Permission denied im Datenverzeichnis

Der Container läuft als `10001:10001`:

```bash
chown -R 10001:10001 ./data ./config
docker compose restart server
```

### Ich habe das Setup-Token verloren

Das Token wird bei jedem Start ausgegeben, solange es noch keinen Administrator gibt: `docker compose logs server | grep -A4 "FIRST-RUN ADMIN SETUP"`. Ein Neustart erzeugt ein neues. Nachdem der Administrator angelegt wurde, funktioniert `/setup` nicht mehr.

### Live-Updates kommen erst nach einem Neuladen an

Dein Reverse-Proxy puffert den Event-Stream unter `/api/v1/events`. Deaktiviere das Response-Buffering (`proxy_buffering off` in nginx, `flush_interval -1` in Caddy). Siehe [Reverse-Proxy und HTTPS](/priva-sync/de/admin/reverse-proxy/).

### Uploads scheitern mit 413 oder bleiben hängen

- `413 Request Entity Too Large` von nginx: Setze `client_max_body_size 0;` (oder einen großen Wert).
- Auch andere vorgeschaltete Proxys oder CDNs (zum Beispiel ein CDN mit Größenlimit) können Anfragen begrenzen. Chunk-Anfragen können bis zu 256 MiB groß sein.
- Das eigene Limit des Servers ist `MAX_UPLOAD_SIZE_MB` (Standard 10240).
- Stelle sicher, dass auf der Festplatte noch Platz frei ist und das Kontingent des Nutzers nicht ausgeschöpft ist.

### Alle haben dieselbe IP, oder Nutzer sperren sich gegenseitig aus

`TRUSTED_PROXIES` ist hinter einem Proxy leer. Der Server protokolliert `forwarding headers received but server.trusted_proxies is empty`. Setze den Wert auf das Netzwerk des Proxys.

### Die Anmeldung klappt, aber der Browser zeigt CORS-Fehler

`CORS_ORIGINS` muss genau die Origin enthalten, die du im Browser verwendest, zum Beispiel `https://cloud.example.com`, ohne abschließenden Pfad.

### Zwei-Faktor-Codes werden abgelehnt

TOTP-Codes hängen von der Uhrzeit ab. Stelle sicher, dass der **Server** und das Smartphone des Nutzers die korrekte Zeit haben (aktiviere NTP auf dem Host). Nach zu vielen falschen Codes ist das Konto für das Sperrfenster blockiert (standardmäßig 15 Minuten), und ein Administrator kann die Login-Sperre aufheben.

### Nutzer erhalten ihre Einladungsmail nicht

Prüfe `SMTP_ENABLED=true`, die SMTP-Einstellungen und das Server-Log auf `mail: send failed`. Siehe [E-Mail-Benachrichtigungen](/priva-sync/de/admin/email/).

### WebDAV antwortet mit 401

Das Kontopasswort wird bei WebDAV nicht akzeptiert. Lege unter *Einstellungen, Sicherheit* ein Geräte-Passwort an. Siehe [Sicherheit und Härtung](/priva-sync/de/admin/security/).

### Office-Dokumente zeigen „Nicht unterstützt“

Siehe [Office-Dokumente](/priva-sync/de/admin/office/). Meistens enthält die URL einen Pfad, oder `BASE_URL` ist vom Document Server aus nicht erreichbar.

### Der Desktop-Client bietet kein Update an

Updates werden nur angeboten, wenn der Server ein veröffentlichtes Release-Image ausführt und der Client älter als der Server ist. Außerdem braucht der Client Internetzugriff auf GitHub. Ein lokal gebautes Image hat kein Client-Manifest.

### Speicherzahlen stimmen nicht

Führe auf der Seite **Jobs** den Job **Speicherzähler neu berechnen** aus oder nutze **Speicher neu berechnen** für einen einzelnen Nutzer. Siehe [Nutzer, Kontingente und Monitoring](/priva-sync/de/admin/users-and-quotas/).

### Als einziger Administrator ausgesperrt

Das Repository enthält das Werkzeug `mkadmin` (`apps/server/cmd/mkadmin`), das ein Admin-Konto direkt in der Datenbank anlegt oder zurücksetzt. Es ist nicht im Server-Image enthalten. Führe es aus einem Checkout mit installiertem Go aus. Das Passwort übergibst du in der Umgebungsvariable `MKADMIN_PASSWORD` oder über die Standardeingabe, nie als Parameter:

```bash
cd priva-sync/apps/server
DATABASE_URL='postgres://privasync:<DB_PASSWORD>@<db-host>:5432/privasync' \
MKADMIN_PASSWORD='<at least 12 characters>' \
  go run ./cmd/mkadmin -username admin -email admin@example.com
```

Bei einem bestehenden Benutzernamen ersetzt es Passwort und Rolle und beendet alle Sitzungen dieses Kontos.

## Hilfe bekommen

Eröffne ein Issue unter <https://github.com/priva-sync/priva-sync/issues> mit deiner Server-Version, dem, was du versucht hast, und den relevanten Logzeilen (entferne Geheimnisse, Adressen und Dateinamen, die du nicht teilen möchtest). Melde Sicherheitsprobleme nicht öffentlich, siehe [Sicherheit und Härtung](/priva-sync/de/admin/security/).
