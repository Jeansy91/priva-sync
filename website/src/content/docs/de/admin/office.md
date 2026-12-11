---
title: Office-Dokumente
description: Öffne und bearbeite Word-, Excel- und PowerPoint-Dateien im Browser mit einem externen, OnlyOffice-kompatiblen Document Server.
sidebar:
  order: 6
---

PrivaSync kann Office-Dokumente im Web-Dateibrowser darstellen und, sofern das Format es zulässt, auch bearbeiten. Einen Editor bringt PrivaSync nicht mit. Stattdessen verbindet es sich mit einem **externen, OnlyOffice-kompatiblen Document Server**, den du separat betreibst (zum Beispiel OnlyOffice Document Server oder Euro-Office). Die Funktion ist aus, bis du sie konfigurierst.

## Was unterstützt wird

- Öffnen von Textdokumenten, Tabellen und Präsentationen: OOXML (DOCX, XLSX, PPTX), OpenDocument-Formate und ältere Binärformate.
- **Bearbeiten und Zurückspeichern** für Formate, die der Document Server nativ bearbeitet und unverändert zurückschreiben kann: OOXML ohne Makros und OpenDocument.
- **Nur Ansicht** für alles andere, zum Beispiel ältere Binärformate und OOXML mit Makros (`docm`, `xlsm`, `pptm`). Der Server öffnet sie, würde beim Speichern aber die Makros verlieren. Deshalb ist das Bearbeiten bewusst deaktiviert.
- PDFs, Text- und Markup-Dateien, EPUB und Bilder nutzen die eigenen Viewer von PrivaSync.
- Das Bearbeiten folgt den normalen Berechtigungen: Besitzer dürfen ihre Dateien bearbeiten, Empfänger eines freigegebenen Ordners nur mit Schreibrecht.

Gespeicherte Änderungen laufen durch die normale Upload-Pipeline. Sie erzeugen also eine neue Version, erscheinen in der Synchronisation und werden im [Audit-Log](/priva-sync/de/admin/users-and-quotas/) als „Euro-Office-Dokument gespeichert“ erfasst.

## Konfigurieren

Setze beide Werte in der `.env` und starte neu:

```ini
DOCUMENT_SERVER_URL=https://office.example.com
DOCUMENT_SERVER_JWT_SECRET=<same secret as in the document server, at least 32 characters>
```

Lass beide leer, um die Funktion ausgeschaltet zu lassen. Wird nur einer der beiden gesetzt, stoppt der Server beim Start.

:::caution[Die drei häufigsten Fehler]
1. **`DOCUMENT_SERVER_URL` ist die Basis-URL ohne Pfad.** Die Weboberfläche hängt `/web-apps/apps/api/documents/api.js` selbst an. Gibst du den vollständigen Skriptpfad an, wird er doppelt angehängt, die Anfrage scheitert mit 404 und der Viewer meldet das Format als nicht unterstützt.
2. **`BASE_URL` muss vom Document Server aus erreichbar sein**, nicht nur vom Browser. Der Document Server lädt die Datei selbst von `{BASE_URL}/office/documents/{token}` herunter und sendet Änderungen an denselben Host zurück. Verwende nie `localhost`, es sei denn, beide laufen auf demselben Rechner und im selben Netzwerk-Namespace.
3. **Das JWT-Secret muss auf beiden Seiten identisch sein.** Erzeuge es mit `openssl rand -hex 32`. Es ist bewusst von `JWT_SECRET` getrennt.
:::

Als Eselsbrücke: `DOCUMENT_SERVER_URL` ist die Sicht des Browsers, `BASE_URL` die Sicht des Document Servers.

## Hinweise zur Sicherheit

- Der Document Server holt Dateien über kurzlebige Tokens (5 Minuten), die jeweils nur für ein Dokument gelten. Er braucht daher kein Konto in PrivaSync.
- Das gemeinsame JWT-Secret signiert nur die Editor-Konfiguration. Das Zurückspeichern nutzt einen separaten Schlüssel, den der Server aus `JWT_SECRET` ableitet und der PrivaSync nie verlässt.
- Nach dem Update von einer Version, die das Bearbeiten noch nicht kannte, müssen offene Editor-Sitzungen einmal neu geöffnet werden.
- Betreibe den Document Server unter einem eigenen Hostnamen mit HTTPS. Der Browser bettet ihn ein, deshalb wird eine Mischung aus HTTP und HTTPS blockiert.

## Fehlerbehebung

| Symptom | Wahrscheinliche Ursache |
| --- | --- |
| „Nicht unterstützt“ bei jedem Dokument | Falsche `DOCUMENT_SERVER_URL` (mit Pfad, nicht erreichbar, falsches Schema) |
| Editor öffnet sich, zeigt aber einen Download- oder Ladefehler | Der Document Server erreicht `BASE_URL` nicht |
| Editor lehnt die Konfiguration ab | Die JWT-Secrets unterscheiden sich |
| Dokument öffnet sich schreibgeschützt | Das Format ist nur lesbar, oder der Nutzer hat kein Schreibrecht |
| Server startet nicht | Nur einer der beiden Werte ist gesetzt, oder das Secret ist kürzer als 32 Zeichen |
