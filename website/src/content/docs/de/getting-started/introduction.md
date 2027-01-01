---
title: Was ist PrivaSync
description: PrivaSync ist selbst gehosteter Datei-Sync für Einzelpersonen und kleine Teams.
sidebar:
  order: 1
---

PrivaSync gleicht deine Dateien zwischen mehreren Geräten und einem zentralen Server ab, den du selbst betreibst. Es besteht aus einem **Go-Server** (REST-API, WebDAV und Sync-Engine), einer **Web-Oberfläche**, die der Server selbst ausliefert, und **Desktop-Clients** für Windows, macOS und Linux. Außerdem gibt es eine [Android-App](../../guide/android-app/) in einem frühen Entwicklungsstand.

Die Prioritäten sind in dieser Reihenfolge: erst Korrektheit, dann Geschwindigkeit. **Kein Datenverlust, auch nicht bei Konflikten.**

## Was PrivaSync besonders macht

- **Klartext-Dateien.** Der Server legt deine Dateien als ganz normale Dateien auf der Platte ab. Das Datenverzeichnis kannst du auf dem Host durchsuchen, sichern oder per `rsync` kopieren, auch ohne dass PrivaSync läuft.
- **Die Datenbank ist ein Index.** PostgreSQL hält nur Index und Metadaten und lässt sich aus dem Datenverzeichnis neu aufbauen.
- **Konflikte behalten beide Seiten.** Ändern zwei Clients dieselbe Datei, bleibt die unterlegene Fassung als Kopie neben dem Original erhalten und lässt sich in der Web-Oberfläche auflösen.
- **Ein Server, ein Container.** Das veröffentlichte Image `ghcr.io/priva-sync/privasync-server` enthält Server und Web-Oberfläche. Zusammen mit PostgreSQL ist das ein Docker-Compose-Stack aus zwei Diensten.

## Was du bekommst

- Bidirektionalen Sync mit beliebig vielen Desktop-Clients, Delta-Sync mit BLAKE3 und fortsetzbare Uploads für große Dateien
- Windows-Cloud-Files-Platzhalter: Dateien erscheinen im Explorer und werden bei Bedarf geladen
- Eine Web-Oberfläche zum Durchsuchen, Hochladen, Suchen, Ansehen und Verwalten von Dateien (Deutsch und Englisch)
- Papierkorb mit Wiederherstellung (er zählt zum Nutzer-Kontingent), öffentliche Links mit optionalem Passwort und Ablaufdatum sowie Freigaben für andere Nutzer
- WebDAV-Zugriff mit Geräte-Passwörtern, für rclone, den Windows-Explorer und andere
- Zwei-Faktor-Anmeldung per TOTP mit Backup-Codes oder Passkeys
- Einen Admin-Bereich für Benutzer, Kontingente, Audit-Log, Geräte und Hintergrundjobs
- Optional Vorschau und Bearbeitung von Office-Dokumenten über einen externen, OnlyOffice-kompatiblen Document-Server
- Optional E-Mail-Benachrichtigungen über deinen eigenen SMTP-Server
- Desktop-Clients, die sich mit signierten Updates selbst aktualisieren

## Für wen es gedacht ist

Für Einzelpersonen und kleine Teams, die Sync im Stil von Dropbox wollen, ohne ihre Daten einem Dritten zu geben, und die einen Docker-Compose-Stack betreiben können. Dieses Handbuch ist für die Person geschrieben, die alles einrichtet.

## Vorab gut zu wissen

- PrivaSync läuft als **genau eine Serverinstanz**. Horizontale Skalierung ist nicht vorgesehen ([ADR-0039](https://github.com/priva-sync/priva-sync/blob/main/docs/adr/0039-single-server-instance.md)).
- Betreibe es hinter einem **Reverse-Proxy mit TLS**, sobald es aus dem Internet erreichbar ist.
- Die Selbst-Aktualisierung der Desktop-Clients lädt von GitHub Releases. Damit Updates funktionieren, muss das GitHub-Repository öffentlich bleiben.

## Wie es weitergeht

- [So funktioniert es](../how-it-works/) erklärt die einzelnen Bausteine.
- Der [Schnellstart](../quick-start/) bringt in etwa fünf Minuten einen Server zum Laufen.
- Der Bereich [Administration](../../admin/installation/) ist das vollständige Einrichtungshandbuch, das [Benutzerhandbuch](../../guide/web-interface/) behandelt den Alltag.
