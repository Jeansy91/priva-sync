---
title: Office-Dokumente
description: Öffne und bearbeite Word-, Excel-, PowerPoint- und OpenDocument-Dateien im Browser, wenn dein Administrator einen Dokumentserver angebunden hat.
sidebar:
  order: 9
---

PrivaSync kann Office-Dokumente direkt im Browser anzeigen und bearbeiten, ohne dass du sie herunterladen musst. Das funktioniert, wenn dein Administrator einen **Office-Dokumentserver** (einen OnlyOffice-kompatiblen Server) an PrivaSync angebunden hat. Ist er nicht eingerichtet, lassen sich Office-Dateien weiterhin wie gewohnt speichern, synchronisieren und herunterladen, aber beim Öffnen erscheint **Für dieses Format ist keine Vorschau verfügbar.** Frag deinen Administrator oder lies das [Administrationshandbuch](/priva-sync/de/admin/installation/).

## Ein Dokument öffnen

Doppelklicke in der Ansicht **Dateien** auf ein Dokument oder wähle in seinem Menü **Ansehen**. Das Dokument öffnet sich in einem Viewer über deiner Dateiliste.

PrivaSync erkennt viele Formate, darunter:

- **Textdokumente**: DOCX, DOC, ODT, RTF und ähnliche
- **Tabellen**: XLSX, XLS, ODS und ähnliche
- **Präsentationen**: PPTX, PPT, ODP und ähnliche

PDF-Dateien, reiner Text, CSV, Markdown und E-Books werden mit den eigenen Viewern von PrivaSync angezeigt, nicht mit dem Dokumentserver.

Auch die [Android-App](/priva-sync/de/guide/android-app/) öffnet Office-Dokumente. Dafür muss das Handy den Dokumentserver erreichen können.

## Ein Dokument bearbeiten

Wenn du Schreibzugriff hast, öffnet sich das Dokument im Bearbeitungsmodus. Änderungen werden automatisch in PrivaSync gespeichert, und die Datei wird für alle aktualisiert, auch auf deinen synchronisierten Computern.

Bearbeiten funktioniert bei modernen Formaten, die sich verlustfrei zurückspeichern lassen: **DOCX, XLSX und PPTX** ohne Makros sowie die **OpenDocument**-Formate (ODT, ODS, ODP). Andere Formate, etwa alte `.doc`-Dateien oder Dokumente mit Makros (`.docm`, `.xlsm`), öffnen sich **schreibgeschützt**, damit ihr Inhalt nie durch eine Formatkonvertierung verändert wird. Um sie zu bearbeiten, lade sie herunter und öffne sie in deinem eigenen Office-Programm.

Das Dokument öffnet sich auch dann schreibgeschützt, wenn du für den Ordner, in dem es liegt, nur **Kann ansehen** hast.

Wie die Rollen funktionieren, steht unter [Teilen](/priva-sync/de/guide/sharing/).

## Wenn zwei Personen gleichzeitig bearbeiten

Hat sich die Datei zwischenzeitlich auf dem Server geändert, zum Beispiel weil jemand von einem anderen Computer aus eine neuere Version gespeichert hat, überschreibt PrivaSync nichts. Das Speichern wird wie jeder andere Konflikt behandelt, und beide Versionen bleiben erhalten. Auf der [Seite Konflikte](/priva-sync/de/guide/conflicts/) kannst du sie dann vergleichen und entscheiden.

## Tipps

- Speichere im Editor und warte einen Moment, bevor du den Tab schließt.
- Jedes Speichern erscheint im Audit-Log deines Administrators als **Euro-Office-Dokument gespeichert**.
- Der Editor ist ein separater Dienst. Ist er vorübergehend nicht erreichbar, siehst du statt des Dokuments **Für dieses Format ist keine Vorschau verfügbar.** Versuche es später erneut oder lade die Datei herunter.
