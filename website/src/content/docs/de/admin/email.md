---
title: E-Mail-Benachrichtigungen
description: Verbinde PrivaSync mit einem SMTP-Server für Einladungen, Passwort-Resets und Benachrichtigungen.
sidebar:
  order: 5
---

Der Mailversand ist **standardmäßig aus**. PrivaSync funktioniert auch ohne ihn, mit einer wichtigen Ausnahme: Neue Konten legt ein Administrator an, und der Nutzer erhält per E-Mail einen Einladungslink. Um Nutzer aufzunehmen, brauchst du also SMTP.

:::caution[Ohne SMTP wird keine Einladung verschickt]
Wenn ein Admin einen Nutzer anlegt, bleibt das Konto unbenutzbar, bis der Nutzer den Einladungslink öffnet und ein Passwort festlegt. Der Link wird ausschließlich per E-Mail zugestellt (er ist 72 Stunden gültig). Mit `SMTP_ENABLED=false` wird die Mail stillschweigend verworfen. Auch Mails zum Zurücksetzen von Passwörtern brauchen SMTP.
:::

## SMTP aktivieren

Trage diese Werte in die `.env` ein und starte den Server neu:

```ini
SMTP_ENABLED=true
SMTP_HOST=smtp.example.com
SMTP_PORT=587
SMTP_USER=noreply@example.com
SMTP_PASSWORD=<password>
SMTP_FROM_NAME=PrivaSync
SMTP_FROM_EMAIL=noreply@example.com
SMTP_TLS_MODE=starttls
```

| `SMTP_TLS_MODE` | Typischer Port | Bedeutung |
| --- | --- | --- |
| `starttls` (Standard) | 587 | Unverschlüsselt verbinden, per STARTTLS aufwerten |
| `tls` | 465 | Implizites TLS (SMTPS) |
| `none` | 25 | Keine Verschlüsselung, nur für ein vertrauenswürdiges lokales Relay |

Mit `SMTP_ENABLED=true` verlangt der Server `SMTP_HOST`, `SMTP_FROM_EMAIL` und einen gültigen TLS-Modus. Fehlt etwas davon, startet er nicht. Siehe die [Konfigurationsreferenz](/priva-sync/de/admin/configuration/).

Setze zuerst `BASE_URL` auf deine öffentliche Adresse, denn die Links in den Mails werden daraus gebildet.

## Welche Mails verschickt werden

Mails werden in der bevorzugten Sprache des Empfängers erzeugt (Englisch oder Deutsch) und über eine dauerhafte Warteschlange zugestellt. Fällt SMTP vorübergehend aus, verzögern sich Mails also, statt verloren zu gehen. Fehler landen im Server-Log.

| Mail | Auslöser | Abhängig von Nutzereinstellung |
| --- | --- | --- |
| Willkommen / Einladung | Ein Admin legt das Konto an | Nein |
| Passwort zurücksetzen | Ein Nutzer fordert einen Reset an | Nein |
| Anfrage und Bestätigung zur Änderung der E-Mail-Adresse | Ein Nutzer ändert seine Adresse (an die neue Adresse, dazu ein Hinweis an die alte) | Nein |
| Zwei-Faktor-Authentifizierung deaktiviert | Ein Nutzer schaltet TOTP ab | Nein |
| Wiederholte Zwei-Faktor-Fehlversuche | Mehrere fehlgeschlagene Eingaben des zweiten Faktors | Nein |
| Passkey registriert | Ein Nutzer fügt einen Passkey hinzu | Nein |
| Freigabe erhalten / Freigabe entzogen | Jemand gibt einen Ordner für den Nutzer frei oder entfernt die Freigabe | Ja |
| Sync-Konflikt | Eine Konfliktkopie wurde erstellt | Ja |
| Warnung zum Speicherkontingent | Der Speicher des Nutzers überschreitet 80 % oder 95 % des Kontingents | Ja |

Die mit „Ja“ markierten Benachrichtigungen steuern Nutzer über ihre Einstellung für E-Mail-Benachrichtigungen in den Kontoeinstellungen. Für neue Konten ist sie standardmäßig aktiviert. Sicherheitsrelevante Mails werden immer verschickt, sobald SMTP aktiviert ist.

## Funktion prüfen

1. Starte den Server neu und beobachte das Log: `docker compose logs -f server`.
2. Lege im Admin-Bereich einen Testnutzer an. Eine erfolgreiche Zustellung protokolliert `mail: sent`, ein Fehler `mail: send failed` samt Grund.
3. Wird gar nichts protokolliert, prüfe, ob `SMTP_ENABLED=true` im Container angekommen ist: `docker compose exec server env | grep SMTP`.
