---
title: Sicherheit und Härtung
description: Empfohlene Einstellungen und die Sicherheitsfunktionen von PrivaSync, die Administratoren kennen sollten.
sidebar:
  order: 10
---

## Checkliste

- [ ] Betreibe PrivaSync **ausschließlich über HTTPS** ([Reverse-Proxy und HTTPS](/priva-sync/de/admin/reverse-proxy/)).
- [ ] Setze ein zufälliges `JWT_SECRET` (mindestens 32 Zeichen) und ein starkes `DB_PASSWORD`. Checke die `.env` nie in ein Repository ein.
- [ ] Setze `BASE_URL` und `CORS_ORIGINS` auf deine öffentliche URL.
- [ ] Setze `TRUSTED_PROXIES` auf das Netzwerk deines Proxys und lass es leer, wenn es keinen Proxy gibt.
- [ ] Veröffentliche den PostgreSQL-Port nicht.
- [ ] Betreibe **genau eine** Server-Instanz.
- [ ] Verschlüssele und schütze Backups, denn sie enthalten Passwort-Hashes und Link-Tokens.
- [ ] Bitte Nutzer, Zwei-Faktor-Authentifizierung oder Passkeys zu aktivieren.
- [ ] Halte den Server aktuell ([Aktualisieren](/priva-sync/de/admin/updating/)).

## Container läuft ohne Root-Rechte

Der Server-Container läuft als fester Benutzer und feste Gruppe `10001:10001`, nicht als root. Vor dem ersten Start übergibst du `./data` und `./config` an diese ID (`chown -R 10001:10001 ./data ./config`). Das Image ändert zur Laufzeit keine Besitzer. Das Konfigurationsverzeichnis ist schreibgeschützt eingehängt.

## Konten und Sitzungen

- Es gibt keine öffentliche Registrierung. Administratoren laden Nutzer ein, Einladungslinks laufen nach 72 Stunden ab.
- Passwörter brauchen mindestens 12 Zeichen und werden als Argon2id-Hashes gespeichert.
- **Login-Sperre:** Nach `MAX_LOGIN_ATTEMPTS` Fehlversuchen (Standard 10) innerhalb von `LOGIN_LOCKOUT_WINDOW` (15 Minuten) wird das Konto vorübergehend gesperrt. Administratoren können die Sperre in der Nutzerliste aufheben.
- **Zweiter Faktor:** Nutzer können in ihren Sicherheitseinstellungen TOTP (Authenticator-App, mit Backup-Codes) aktivieren und **Passkeys** (WebAuthn) registrieren. Fehlgeschlagene Eingaben des zweiten Faktors haben einen eigenen Zähler (`MAX_TWO_FA_ATTEMPTS`, Standard 5). Ist [SMTP](/priva-sync/de/admin/email/) aktiviert, erhalten Nutzer Benachrichtigungen per Mail, wenn die Zwei-Faktor-Authentifizierung deaktiviert, ein Passkey hinzugefügt wird oder wiederholt Fehlversuche beim zweiten Faktor auftreten.
- Aktuell gibt es keine Servereinstellung, die alle Nutzer zur Zwei-Faktor-Authentifizierung zwingt. Sieh in der Spalte **2FA** der Nutzerliste nach und sprich Nutzer direkt an.
- Access-Tokens sind kurzlebig (standardmäßig 15 Minuten). Refresh-Tokens rotieren bei jeder Verwendung. Verkürze `REFRESH_TOKEN_TTL`, wenn sich Geräte öfter neu anmelden sollen.
- Passkeys sind an den Hostnamen in `BASE_URL` gebunden. Ändere den Hostnamen nicht, nachdem Nutzer Passkeys registriert haben.

## Rate-Limits

Eingebaute Limits pro IP schützen sensible Endpunkte:

| Endpunktgruppe | Limit |
| --- | --- |
| Login und Passkey-Login | 5 Anfragen pro Minute (Burst 5) |
| Entsperren öffentlicher Freigaben per Passwort | 5 Anfragen pro Minute (Burst 5), eigener Bucket |
| Client-Update-Feed und Token-Download-Endpunkte | 1 Anfrage pro Sekunde (Burst 30) |
| Anonyme öffentliche Freigabe-Seiten | 2 Anfragen pro Sekunde (Burst 60) |
| WebDAV | 20 Anfragen pro Sekunde (Burst 100) |

Diese Limits wirken nur, wenn der Server die echte Client-Adresse sieht. Darum ist `TRUSTED_PROXIES` wichtig.

## WebDAV nutzt App-Passwörter

Das Kontopasswort funktioniert am WebDAV-Port **nicht**. Basic Authentication kann keinen zweiten Faktor abfragen. Würde der Server das Kontopasswort akzeptieren, könnte jeder, der es kennt, TOTP umgehen. Stattdessen legt jeder Nutzer unter *Einstellungen, Sicherheit, Geräte-Passwörter (WebDAV)* ein **Geräte-Passwort** an:

- ein Passwort pro Gerät oder Programm, das genau einmal angezeigt wird;
- einzeln widerrufbar, ohne das Konto anzutasten;
- der Server speichert nur einen Hash und merkt sich, wann jedes Passwort zuletzt verwendet wurde.

Wenn du rclone oder eingebundene Laufwerke mit einem Kontopasswort eingerichtet hast, musst du sie auf ein Geräte-Passwort umstellen. Der Desktop-Client verwendet ein eigenes Token und ist davon nicht betroffen.

## Öffentliche Links

Öffentliche Freigabe-Links lassen sich mit einem Passwort schützen. Das Audit-Log erfasst erstellte und entfernte Freigaben. Die Seite **Statistiken** zeigt, wie viele Freigaben aktiv und wie viele passwortgeschützt sind.

## Größenlimits für Anfragen

JSON-API-Anfragen sind auf 1 MiB begrenzt (64 KiB für Login und andere Endpunkte mit Zugangsdaten). Die Größe von Datei-Uploads begrenzt `MAX_UPLOAD_SIZE_MB`.

## Updates sind signiert

Updates für den Desktop-Client tragen eine Ed25519-Signatur, die der Client vor der Installation prüft. Ein kompromittierter Download-Host kann Clients keinen unsignierten Code unterschieben.

## Sicherheitslücken melden

Eröffne bei Sicherheitsproblemen bitte keine öffentlichen Issues. Nutze das private Meldeformular auf GitHub: [Sicherheitslücke melden](https://github.com/priva-sync/priva-sync/security/advisories/new). Weitere Details stehen in der [SECURITY.md](https://github.com/priva-sync/priva-sync/blob/main/SECURITY.md).
