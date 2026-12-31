---
title: Glossar
description: Die wichtigsten Begriffe in PrivaSync und in diesem Handbuch.
sidebar:
  order: 3
---

Das projekteigene Glossar ([docs/glossary.md](https://github.com/priva-sync/priva-sync/blob/main/docs/glossary.md)) ist ausführlicher und entwicklerorientiert. Hier stehen die Begriffe, denen Administratoren begegnen.

## Server

**Quota** (UI: Kontingent): Speicher-Budget eines Nutzers. Belegte Bytes plus Papierkorb zählen dagegen; der Papierkorb hat kein eigenes Limit (ADR-0004).

**Sync Root** (UI: Sync-Ordner): ein vom Nutzer registrierter Ordner der obersten Ebene. Jede Datei gehört zu genau einem Sync Root.

**Share** (Freigabe): gibt einem zweiten Akteur Zugriff auf einen Pfad innerhalb eines Sync Roots. Zwei Typen: `public` (anonymer Link per Token) und `user` (an einen konkreten Empfänger). Freigaben können Schreibzugriff erlauben und ablaufen.

**Shared Mount** (Geteilter Einhängepunkt): Sicht des Empfängers auf eine eingehende Nutzer-Freigabe. Erscheint wie ein eigener Wurzelordner, ist technisch aber ein Verweis auf Sync Root und Pfad des Gebers. Öffentliche Links bilden keinen Shared Mount (ADR-0010, ADR-0012).

**Konflikt:** konkurrierende Schreibvorgänge auf denselben Pfad. Der Verlierer landet als `<orig>.conflict-<ts>.<ext>`, ein Konflikt-Eintrag hält den Bezug (ADR-0003).

**Papierkorb:** Soft-Delete-Bereich. Gelöschte Dateien zählen weiter zur Quota, bis der Papierkorb geleert wird, der Purge-Job (30 Tage) greift oder der Sync Root gelöscht wird.

**Quota-Zustand:** `ok`, `warning80` oder `critical95`. Der Eintritt in eine höhere Stufe löst genau eine Mail aus (wenn SMTP konfiguriert ist); der Abstieg ist still.

**Sync Coordinator:** der Dienst, der alle mutierenden Dateioperationen als eine Transaktion orchestriert, die Quota vor dem Staging prüft und Versionskonflikte (409) von echten Konflikten unterscheidet (ADR-0022).

**Outbox:** Tabelle für transaktional erfasste Seiteneffekte (Storage-Rename, SSE, Mail), die ein In-Process-Worker abarbeitet.

**Document Server** (ADR-0027): extern betriebener, OnlyOffice-API-kompatibler Server für Office-Vorschau und -Bearbeitung. Eine leere `document_server.url` bedeutet: Feature aus.

**App-Passwort / Geräte-Passwort** (ADR-0040): Passwort pro Gerät für WebDAV. Das Kontopasswort funktioniert auf dem WebDAV-Port nicht. Es wird einmal angezeigt, ist einzeln widerrufbar, und der Server speichert nur den Hash.

**Changes-Feed** (ADR-0036): der Endpunkt, über den Desktop-Clients alle Änderungen seit ihrem Cursor abholen. Der Cursor ist eine monotone Änderungssequenz, kein Zeitstempel.

**Release** (ADR-0088): GitHub-Release `vX.Y.Z` mit den Client-Assets. Die Client-Version entspricht immer der Server-Version; der Server verteilt keine Binaries selbst.

**Target:** Plattform-Schlüssel im Updater-Format: `windows-x86_64`, `darwin-aarch64`, `darwin-x86_64`, `linux-x86_64`, `linux-aarch64`.

## Desktop

**Platzhalter:** eine im Explorer sichtbare Datei, die erst beim Öffnen geladen wird (Windows Cloud Files).

**Voll-Walk** (ADR-0037): komplette Traversierung eines Sync Roots gegen den lokalen Index, um Offline-Änderungen nachzuholen. Läuft bei Start, Reconnect und periodisch als Sicherheitsnetz; gechunkt, mit Checkpoint, fortsetzbar.

**Bulk-Delete-Guard** (ADR-0064): pausiert einen Sync Root und fragt nach, wenn eine Löschung verdächtig groß ist (über 30 % der verfolgten Einträge oder eine absolute Schwelle).

**Verschieben** (ADR-0063): dieselbe Datei liegt danach unter einem anderen Pfad im selben Sync Root, erkannt an der Dateiidentität, nicht am Namen.

**Widerruf:** eine Freigabe, die gelöscht wurde, abgelaufen ist oder deren Root gelöscht wurde. Lokal wirkt das wie das Entfernen des Mounts.
