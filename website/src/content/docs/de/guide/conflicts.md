---
title: Konflikte auflösen
description: Was ein Sync-Konflikt ist, warum PrivaSync nie eine Version verliert und wie du Konflikte in der Weboberfläche oder im Desktop-Client auflöst.
sidebar:
  order: 4
---

Ein **Konflikt** entsteht, wenn dieselbe Datei an zwei Orten geändert wird, bevor die Änderungen zusammengeführt wurden, zum Beispiel wenn du ein Dokument auf dem Laptop offline bearbeitest und eine Kollegin es gleichzeitig auf dem Server ändert.

Die meisten Sync-Werkzeuge lassen stillschweigend eine Version gewinnen. PrivaSync nicht. **Keine Version wird jemals verworfen.** Eine Version bleibt am ursprünglichen Pfad, die andere wird direkt daneben als Kopie mit `.conflict` im Namen gespeichert, zum Beispiel `report.conflict-<timestamp>.docx`. Du entscheidest später, welche du behältst, und in der Zwischenzeit geht nichts verloren, selbst wenn du wochenlang wartest.

:::note
Wenn zwei Clients exakt denselben Inhalt hochladen, ist das kein Konflikt. PrivaSync erkennt, dass die Dateien identisch sind, und behält einfach eine.
:::

![Einen Konflikt mit nebeneinanderliegendem Vergleich auflösen](../../../../assets/guide/conflict-resolve.png)

## Woran du einen Konflikt erkennst

- Die Seite **Konflikte** in der Weboberfläche listet sie auf. Wenn alles in Ordnung ist, steht dort **Keine offenen Konflikte**.
- Der Desktop-Client zeigt **Konflikt** als Status an, ergänzt einen Eintrag im Tray-Menü und listet sie auf seiner Seite **Konflikte** unter **Sync-Konflikte** auf.
- Wenn dein Administrator E-Mail eingerichtet hat, kannst du auch per E-Mail benachrichtigt werden. Konflikt-E-Mails kommen als tägliche Zusammenfassung, nicht als eine Nachricht pro Datei.

Eine Konfliktkopie belegt Speicherplatz und zählt deshalb zu deinem [Speicherkontingent](/priva-sync/de/guide/trash/), bis du sie auflöst.

## Einen Konflikt in der Weboberfläche auflösen

1. Öffne **Konflikte** in der Seitenleiste. **Offene** Konflikte stehen zuerst, **Aufgelöste** darunter.
2. Wähle **Auflösen** neben der Datei. Mit **Herunterladen** kannst du dir die Konfliktversion vorher auf deinem Computer ansehen.
3. Im Dialog **Konflikt lösen** siehst du beide Versionen nebeneinander, mit exakter Größe und Änderungsdatum. Die Unterschiede sind hervorgehoben. Stimmen Größe und Datum überein, weist PrivaSync darauf hin, dass der Inhalt höchstwahrscheinlich gleich ist.
4. Bei Textdateien zeigt **Vergleich anzeigen** einen zeilenweisen Vergleich. Bei gängigen Bildformaten bis 25 MB zeigt der Dialog beide Bilder nebeneinander. Binärdateien und Dateien über 1 MB lassen sich nicht als Text vergleichen.
5. Wähle, was passieren soll.

| Auswahl | Ergebnis |
|---|---|
| **Aktuelle behalten** | Die aktuelle Version bleibt, die Konfliktversion wird verworfen. |
| **Konfliktversion übernehmen** | Die Konfliktversion ersetzt die aktuelle. |
| **Beide behalten** | Die Konfliktversion wird zu einer eigenen Datei, nichts wird verworfen. |

Im Dialog heißen die Versionen **Aktuelle Version** und **Konfliktversion**. Wenn du dir nicht sicher bist, ist **Beide behalten** immer die sichere Wahl, denn eine Datei kannst du später löschen, eine verworfene aber nicht zurückholen.

## Einen Konflikt im Desktop-Client auflösen

Findet der Desktop-Client einen Konflikt, behält er die Server-Version am ursprünglichen Pfad und legt deine lokale Version als `.conflict`-Kopie daneben. Öffne die Seite **Konflikte** über die Kopfzeile, suche die Datei unter **Sync-Konflikte** und wähle **Lösen…**. Der Dialog entspricht dem der Weboberfläche, nur mit anderen Beschriftungen.

| Auswahl | Ergebnis |
|---|---|
| **Server-Version behalten** | Die lokale Konfliktkopie wird gelöscht. |
| **Lokale Version übernehmen** | Deine lokale Version ersetzt die Datei und wird hochgeladen. |
| **Beide behalten** | Die Konfliktkopie wird zu einer eigenen Datei. |

Dieselbe Seite listet auch **Sync-Fehler** auf, also Dateien, die noch nicht synchronisiert werden konnten. PrivaSync versucht es mit wachsenden Pausen immer wieder, und **Sofort erneut versuchen** startet sofort einen neuen Versuch. Unter Windows kannst du außerdem im Explorer-Kontextmenü **Konflikt auflösen** wählen.

## Tipps, um Konflikte zu vermeiden

- Lass den Desktop-Client die Synchronisation abschließen, bevor du deinen Computer ausschaltest oder eine Datei anderswo bearbeitest.
- Sprich mit deinen Kolleginnen und Kollegen ab, wer ein gemeinsames Dokument bearbeitet, oder nutze den [Office-Editor](/priva-sync/de/guide/office-documents/), damit ihr an einer Kopie arbeitet.
- Anwendungen, die eine Datenbankdatei geöffnet halten, etwa manche Access- oder Legacy-Family-Tree-Dateien, werden erst hochgeladen, wenn sie geschlossen sind, damit PrivaSync nie eine halb geschriebene Datei kopiert.
