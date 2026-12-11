---
title: Papierkorb und Speicher
description: So funktioniert der PrivaSync-Papierkorb, wie du gelöschte Dateien wiederherstellst und warum gelöschte Dateien weiterhin auf dein Kontingent angerechnet werden.
sidebar:
  order: 5
---

Wenn du in PrivaSync eine Datei oder einen Ordner löschst, verschwindet sie nicht einfach. Sie wandert in den **Papierkorb**, aus dem du sie wiederherstellen kannst. Das Gleiche passiert, wenn eine Löschung auf deinem Computer mit dem Server synchronisiert wird.

![Der Papierkorb mit Speicherbelegung](../../../../assets/guide/trash.png)

## Dateien wiederherstellen oder löschen

Öffne **Papierkorb** in der Seitenleiste. Jede gelöschte Datei zeigt ihre **Größe** und **Gelöscht am**. Mit **Listenansicht** und **Ordneransicht** wechselst du zwischen einer flachen Liste und einer Darstellung wie in den Ordnern, aus denen die Dateien stammen.

- **Wiederherstellen** legt eine Datei dorthin zurück, wo sie war. Eine wiederhergestellte Datei wird wieder mit deinem Computer synchronisiert.
- **Endgültig löschen** entfernt eine Datei für immer. PrivaSync fragt nach einer Bestätigung, denn das lässt sich nicht rückgängig machen.
- Um mehrere Dateien auf einmal zu bearbeiten, hake sie über die Kontrollkästchen an (oder wähle **Alle auswählen**) und wähle **Auswahl wiederherstellen** oder **Auswahl endgültig löschen**.
- **Papierkorb leeren** entfernt alles auf einmal.

Wenn du einen Ordner löschst, wandert der gesamte Ordner mit allem, was darin liegt, in den Papierkorb.

## Automatisches Aufräumen

Dateien bleiben **30 Tage** im Papierkorb. Danach entfernt PrivaSync sie automatisch. Die Fußzeile der Papierkorb-Seite erinnert dich daran, mit einer Zeile wie *3 Dateien im Papierkorb · Dateien werden 30 Tage nach dem Löschen automatisch entfernt*.

## Der Papierkorb zählt zu deinem Kontingent

Das überrascht viele, merk es dir also: **Dateien im Papierkorb belegen weiterhin Speicherplatz**. Dein Kontingent umfasst sowohl deine Dateien als auch deinen Papierkorb.

- Die Anzeige **Speicher** in der Seitenleiste und der Wert **Belegt** im Papierkorb zeigen die Summe.
- Wenn dein Speicherplatz aufgebraucht ist, werden Uploads abgelehnt, bis du Platz schaffst. Am schnellsten geht das mit **Papierkorb leeren** oder indem du große Dateien endgültig löschst.
- PrivaSync löscht nie von sich aus etwas aus deinem Papierkorb, bevor die 30 Tage um sind, auch nicht bei vollem Speicher. So verschwindet nichts hinter deinem Rücken, das du vielleicht noch brauchst.
- Auch Konfliktkopien belegen Speicherplatz, bis du sie [auflöst](/priva-sync/de/guide/conflicts/).

Dein Kontingent legt dein Administrator fest. Wenn du mehr Platz brauchst, frag ihn.

## Gut zu wissen

- Wenn eine Person mit Schreibzugriff in einem Ordner, den du mit ihr geteilt hast, eine Datei löscht, landet die Datei in **deinem** Papierkorb, weil der Ordner dir gehört. Die Person kann sie dort nicht sehen. Siehe [Teilen](/priva-sync/de/guide/sharing/).
- Einen ganzen **Sync-Ordner** zu löschen ist etwas anderes. Dabei wird der Ordner mit allen Dateien, Konflikten und Freigaben entfernt, und auch der Papierkorb-Inhalt dieses Ordners geht verloren. PrivaSync bittet dich zur Bestätigung, den Ordnernamen einzutippen.
- Einen Sync-Ordner im Desktop-Client zu entfernen löscht auf dem Server **nichts**.
