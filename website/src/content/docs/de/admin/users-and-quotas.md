---
title: Nutzer, Kontingente und Monitoring
description: "Der Verwaltungsbereich der Weboberfläche: Nutzer, Speicherkontingente, Geräte, Statistiken, Audit-Log und Hintergrund-Jobs."
sidebar:
  order: 7
---

Administratoren sehen in der Weboberfläche den Bereich **Verwaltung** mit den folgenden Seiten. Alles hier ist zusätzlich serverseitig auf Konten mit der Admin-Rolle beschränkt.

## Nutzer

Es gibt keine öffentliche Registrierung. Konten legt ein Administrator an.

### Nutzer hinzufügen

1. Öffne **Benutzerverwaltung** und wähle **Benutzer anlegen**.
2. Gib einen Benutzernamen (3 bis 64 Zeichen: Buchstaben, Ziffern, `.`, `_`, `-`), eine E-Mail-Adresse und eine Rolle (Nutzer oder Admin) an.
3. Der Nutzer erhält eine E-Mail mit einem Link, über den er sein eigenes Passwort festlegt. Der Link ist 72 Stunden gültig. Dafür brauchst du [SMTP](/priva-sync/de/admin/email/).

Passwörter müssen mindestens 12 Zeichen lang sein.

### Nutzer verwalten

Das Aktionsmenü jedes Nutzers bietet:

| Aktion | Wirkung |
| --- | --- |
| **Kontingent setzen** | Maximaler Speicher in GB. `0` bedeutet unbegrenzt. |
| **Speicher neu berechnen** | Berechnet den belegten Speicher des Nutzers aus den Dateien neu. |
| **Login-Sperre aufheben** | Hebt eine vorübergehende Sperre nach zu vielen fehlgeschlagenen Anmeldungen auf. |
| **Sperren / Entsperren** | Deaktiviert oder reaktiviert das Konto. Ein gesperrtes Konto kann sich nicht anmelden. |
| **Zum Admin / Admin entziehen** | Ändert die Rolle. |

Die Tabelle zeigt außerdem pro Nutzer die Speichernutzung, die Größe des Papierkorbs, ob die Zwei-Faktor-Authentifizierung aktiv ist und ob das Konto aktiv oder gesperrt ist.

## Speicherkontingente

- Dateien im Papierkorb **zählen zum Kontingent**, bis sie endgültig gelöscht werden.
- Überschreitet die Nutzung eines Nutzers 80 % (Warnung) bzw. 95 % (kritisch), kann er eine Benachrichtigungsmail erhalten, sofern SMTP aktiv ist und er Benachrichtigungen eingeschaltet hat.
- Wenn die Zähler nach einer Wiederherstellung oder manuellen Dateiänderungen nicht stimmen, nutze **Speicher neu berechnen** für den Nutzer oder starte den Job „Speicherzähler neu berechnen“ (siehe unten).

## Statistiken

Die Seite **Statistiken** ist eine Live-Übersicht: Server-Version, Laufzeit, Datenbankgröße, ausstehende Outbox-Einträge, Nutzerzahlen (gesamt, aktiv, Admins, mit 2FA, gesperrt), Sync-Ordner, Dateien (aktiv, im Papierkorb, offene Konflikte), Freigaben (gesamt, aktiv, passwortgeschützt), belegter Speicher und Summe der Kontingente, freier und gesamter Festplattenplatz, Kontingent-Status bei 80 % und 95 % sowie Anmeldungen und fehlgeschlagene Anmeldungen der letzten 24 Stunden.

Behalte hier den freien Festplattenplatz im Blick.

## Geräte

Die Seite **Geräte** listet jeden angemeldeten Client mit Nutzer, Gerätename, Plattform, Betriebssystemversion, Client-Version, IP-Adresse und letztem Zugriff. Wenn du einen Eintrag entfernst, verschwindet er nur aus dieser Übersicht. Die Sitzung des Geräts bleibt gültig, und der Eintrag erscheint wieder, sobald das Gerät erneut synchronisiert. Um ein Gerät auszusperren, sperrst du den Nutzer.

## Audit-Log

Das **Audit-Log** zeigt sicherheitsrelevante Ereignisse, neueste zuerst, filterbar nach Ereignis, Nutzer und Zeitraum. Zu den Ereignissen gehören:

- Anmeldungen (Erfolg, Fehlschlag, Sperre), Abmeldung, Token-Erneuerung
- Passwortänderung und -Reset, Änderung von Benutzername und E-Mail-Adresse
- Zwei-Faktor-Authentifizierung aktiviert oder deaktiviert
- Gelöschte Dateien, gespeicherte Office-Dokumente
- Erstellte und entfernte Freigaben
- Admin-Aktionen: Nutzer angelegt, geändert, gelöscht, Kontingent gesetzt, Speicher neu berechnet, Nutzer entsperrt

Die zu jedem Ereignis protokollierte IP-Adresse ist nur aussagekräftig, wenn `TRUSTED_PROXIES` korrekt gesetzt ist, siehe [Reverse-Proxy und HTTPS](/priva-sync/de/admin/reverse-proxy/).

## Hintergrund-Jobs

Die Seite **Jobs** zeigt die Wartungs-Jobs mit letztem Lauf, Status und verarbeiteten Einträgen. Jeder lässt sich mit **Jetzt ausführen** manuell starten, pro Job läuft immer nur ein Durchlauf gleichzeitig.

| Job | Zeitplan | Was er tut |
| --- | --- | --- |
| Papierkorb leeren (>30 Tage) | Täglich, 00:00 UTC | Entfernt Papierkorb-Einträge, die älter als 30 Tage sind, endgültig |
| Alte Anmeldeversuche bereinigen | Täglich, 00:00 UTC | Räumt den Verlauf der Anmeldeversuche auf |
| Verwaiste Sidecars entfernen | Wöchentlich, 00:00 UTC | Löscht Metadaten-Dateien von Sync-Ordnern und Freigaben, deren Datenbankzeile nicht mehr existiert (Nutzer-Metadaten bleiben bewusst für die Wiederherstellung erhalten) |
| Verwaiste Thumbnails entfernen | Wöchentlich, 00:00 UTC | Löscht gecachte Thumbnails, die zu keiner Datei mehr gehören |
| Fehlende Ordner-Einträge nachziehen | Wöchentlich, 00:00 UTC | Repariert fehlende Ordnerzeilen im Index |
| Speicherzähler neu berechnen | Wöchentlich, 00:00 UTC | Berechnet den belegten Speicher pro Nutzer neu |
| Verwaiste User-Datenordner löschen | Nur manuell | Löscht Datenordner von Nutzern, die weder in der Datenbank noch in den Metadaten existieren |

:::caution
„Verwaiste User-Datenordner löschen“ löscht Daten. Stelle sicher, dass du ein Backup hast und verstehst, warum Ordner verwaist sind, zum Beispiel nach einer fehlgeschlagenen Wiederherstellung, bevor du den Job ausführst.
:::
