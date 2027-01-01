---
title: Die Weboberfläche nutzen
description: Melde dich an, durchsuche, lade hoch, suche und zeige deine Dateien in der PrivaSync-Weboberfläche an.
sidebar:
  order: 1
---

Die Weboberfläche ist der schnellste Weg, von jedem Browser aus an deine Dateien zu kommen. Du musst nichts installieren. Öffne die Adresse deines PrivaSync-Servers, zum Beispiel `https://cloud.example.com`, und melde dich an.

![Die PrivaSync-Dateiansicht mit Ordnerbaum und Detailbereich](../../../../assets/guide/files-light.png)

## Anmelden

Auf der Anmeldeseite hast du drei Möglichkeiten.

- **Benutzername und Passwort.** Gib beides ein und wähle **Anmelden**. Setze das Häkchen bei **Angemeldet bleiben**, wenn du ein Gerät nutzt, auf das nur du Zugriff hast.
- **Zwei-Faktor-Code.** Wenn du die Zwei-Faktor-Authentifizierung aktiviert hast, fragt PrivaSync als Nächstes nach dem **Authenticator-Code**. Handy verloren? Wähle stattdessen **Backup-Code verwenden**. Jeder Backup-Code funktioniert nur einmal. Mehr dazu unter [Konto und Sicherheit](/priva-sync/de/guide/account-security/).
- **Passkey.** Wähle **Mit Passkey anmelden**, um dich per Fingerabdruck, Gesichtserkennung oder Sicherheitsschlüssel ohne Passwort anzumelden. Dafür musst du zuerst in den Einstellungen einen Passkey hinzufügen.

Passwort vergessen? Wähle **Passwort vergessen?**, gib deine E-Mail-Adresse ein, und PrivaSync schickt dir einen Link zum Zurücksetzen, der eine Stunde gültig ist. Dafür muss dein Administrator den E-Mail-Versand eingerichtet haben.

:::note
Es gibt keine öffentliche Registrierung. Dein Administrator legt dein Konto an, und du bekommst eine E-Mail mit einem Link, über den du dein eigenes Passwort festlegst. Wenn ein ganz neuer Server zum ersten Mal startet, sieht der Administrator stattdessen die Seite **Erstes Setup**. Siehe die [Installationsanleitung](/priva-sync/de/admin/installation/).
:::

## Der Aufbau

Über die Seitenleiste links erreichst du die wichtigsten Bereiche.

| Eintrag | Was du dort findest |
|---|---|
| **Dateien** | Deine Sync-Ordner und die mit dir geteilten Ordner |
| **Freigaben** | Alles, was du mit anderen Personen oder über Links geteilt hast |
| **Konflikte** | Sync-Konflikte, über die du entscheiden musst, siehe [Konflikte](/priva-sync/de/guide/conflicts/) |
| **Papierkorb** | Gelöschte Dateien, die du noch wiederherstellen kannst, siehe [Papierkorb und Speicher](/priva-sync/de/guide/trash/) |
| **Einstellungen** | Profil, Passwort, Zwei-Faktor, Passkeys, Sprache und Darstellung |
| **Client herunterladen** | Download-Links für den Desktop-Client |

Die Anzeige **Speicher** in der Seitenleiste zeigt, wie viel von deinem Kontingent du belegst. Hat dein Konto eine Administratorrolle, erscheint zusätzlich der Bereich **Verwaltung**.

## Sync-Ordner

Alles, was du in PrivaSync speicherst, liegt in einem **Sync-Ordner**. Ein Sync-Ordner ist ein Ordner auf oberster Ebene, zum Beispiel *Dokumente* oder *Fotos*. Jeden davon kannst du mit dem [Desktop-Client](/priva-sync/de/guide/desktop-client/) auf deine Computer spiegeln.

Wenn du noch keinen hast, steht in der Dateiansicht **Noch kein Sync-Ordner**. Wähle **Neuer Sync-Ordner**, gib einen Namen ein und wähle **Erstellen**.

Die Dateiansicht teilt das, was du siehst, in Bereiche:

- **Eigene** sind deine Sync-Ordner.
- **Mobile Geräte** sind Sync-Ordner, die zu einem Smartphone oder Tablet gehören, etwa das Kamera-Backup der [Android-App](/priva-sync/de/guide/android-app/). Sie tragen ein Telefon-Symbol und verhalten sich sonst wie jeder andere Sync-Ordner. Der Bereich erscheint erst, wenn es ein solches Gerät gibt.
- **Mit mir geteilt** sind Ordner, die andere Personen mit dir geteilt haben. Siehe [Teilen](/priva-sync/de/guide/sharing/).

## Dateien durchsuchen

### Tabelle oder Raster

Mit dem Ansichtswechsler in der Werkzeugleiste schaltest du zwischen **Tabelle** und **Raster** um. Die Tabelle zeigt **Name**, **Größe** und **Geändert**, und du kannst sortieren, indem du auf eine Spaltenüberschrift klickst oder **Sortieren nach** verwendest. Das Raster zeigt große Vorschaubilder und eignet sich für Fotos und andere Bilder. PrivaSync merkt sich deine Wahl.

![Dateien in der Rasteransicht mit Vorschaubildern](../../../../assets/guide/files-grid-light.png)

### Ordnerbaum

Der Baum links listet deine Sync-Ordner auf und öffnet Unterordner, sobald du sie aufklappst. Zieh am Rand der Seitenleiste, um ihre Breite zu ändern. Wenn du es lieber aufgeräumter magst, kannst du den Baum in den **Einstellungen** unter **Datei-Baum** ausschalten.

Mit einem Rechtsklick auf einen Ordner im Baum, oder mit Umschalt+F10, wenn er den Fokus hat, öffnest du sein Menü. Im Sync-Ordner, in dem du gerade arbeitest, bekommst du dieselben Aktionen wie in der Dateiliste, etwa **Neuer Ordner**, **Hochladen**, **Teilen**, **Umbenennen**, **Verschieben**, **Kopieren** und **Löschen**. Für Ordner in anderen Sync-Ordnern bietet das Menü **Öffnen**, **Als ZIP herunterladen**, **Teilen**, **Lokal anzeigen**, **Neuer Ordner** und **Hochladen**. Ein Sync-Ordner ganz oben im Baum hat dasselbe Menü wie in der Liste der Sync-Ordner, und einen mit dir geteilten Ordner kannst du dort verlassen.

### Detailbereich

Wähle eine Datei oder einen Ordner aus und klicke auf **Details einblenden**, um rechts den Detailbereich zu öffnen. Er zeigt Typ, Größe, Änderungszeit, Pfad, Eigentümer und **Letzte Änderung von**. Bei geteilten Elementen steht dort außerdem, wer lesen und wer schreiben darf. Der Bereich bietet Kurzbefehle für **Teilen**, **Herunterladen** und **Vorschau öffnen**. Mit **Details ausblenden** schließt du ihn wieder.

### Mehrere Elemente auswählen

Wähle Elemente einzeln aus, halte die Maustaste gedrückt und zieh ein Rechteck um sie (Lasso), oder drücke `Strg+A` (`Cmd+A` unter macOS), um alles Sichtbare auszuwählen. Danach erscheint eine Leiste mit **Verschieben**, **Herunterladen** und **Löschen** für die gesamte Auswahl. Mit `Esc` hebst du die Auswahl auf, und die Taste `Entf` öffnet den Löschdialog.

### Alltägliche Aktionen

Klicke mit der rechten Maustaste auf eine Datei oder einen Ordner, oder nutze das Aktionsmenü, um sie zu **Öffnen**, **Herunterladen**, **Teilen**, **Umbenennen**, **Kopieren** oder **Löschen**. Ordner kannst du außerdem mit **Als ZIP herunterladen** herunterladen, und im selben Menü legst du einen **Neuen Ordner** an. Textdateien haben die Aktion **Bearbeiten**, die einen eingebauten Editor öffnet.

Beim Löschen wandert das Element in den [Papierkorb](/priva-sync/de/guide/trash/). Von dort kannst du es wiederherstellen.

## Hochladen

Es gibt drei Wege zum Hochladen.

1. **Drag and drop.** Zieh Dateien oder ganze Ordner an eine beliebige Stelle in der Dateiliste. Während du ziehst, zeigt PrivaSync **Dateien loslassen zum Hochladen** an.
2. **Hochladen-Schaltfläche.** Öffne das Menü **Hochladen** und wähle **Dateien hochladen** oder **Ordner hochladen**.
3. **Leerer Ordner.** In einem leeren Ordner kannst du einfach auf die Fläche klicken oder Dateien hineinziehen.

Ein Bereich **Uploads** zeigt den Fortschritt und meldet jede Datei als **Fertig** oder mit einem Fehler. Wird ein Upload abgelehnt, weil dein Speicherplatz aufgebraucht ist, schaffe im Papierkorb Platz oder bitte deinen Administrator um ein größeres Kontingent.

:::tip
Die Weboberfläche eignet sich gut für gelegentliche Uploads. Für große Dateien, große Ordner und instabile Verbindungen nutzt du besser den [Desktop-Client](/priva-sync/de/guide/desktop-client/). Er lädt große Dateien in Teilen hoch, setzt nach einer Unterbrechung fort und übernimmt Änderungen selbstständig.
:::

Dein Administrator kann eine maximale Dateigröße für Uploads festgelegt haben.

## Suchen

Nutze das Suchfeld in der Werkzeugleiste. In einem Sync-Ordner durchsucht es diesen Ordner. Auf oberster Ebene steht dort **In allen Sync-Ordnern suchen…**, und die Suche umfasst alle deine Ordner, auch die mit dir geteilten. Die Ergebnisse sind nach Sync-Ordnern gruppiert, und **Mehr laden** zeigt weitere Treffer. Mit **Suche leeren** gehst du zurück.

## Dateien in der Vorschau ansehen

Doppelklicke auf eine Datei oder nutze **Ansehen**, **Abspielen** oder **Lesen**, um sie zu öffnen, ohne sie vorher herunterzuladen. Die eingebauten Viewer decken Folgendes ab:

- Bilder, auch HEIC und TIFF, mit einer Galerie zum Durchblättern
- PDF-Dokumente
- Video und Audio, mit einer Playlist für Audio
- Text und Code, mit einem Editor
- E-Books (EPUB) und Comics (CBZ und CBR)
- ZIP-Archive (**Inhalt anzeigen**)
- 3D-Modelle und Schriftarten
- Office-Dokumente, wenn dein Administrator einen Dokumentserver angebunden hat, siehe [Office-Dokumente](/priva-sync/de/guide/office-documents/)

Gibt es für ein Format keinen Viewer, meldet PrivaSync **Für dieses Format ist keine Vorschau verfügbar.** und du kannst die Datei stattdessen herunterladen.

## Dunkelmodus

Öffne die **Einstellungen** und wähle unter **Darstellung** eine Option: **Hell**, **Dunkel** oder **System**. **System** folgt der Einstellung deines Geräts.

![Die Dateiansicht im Dunkelmodus](../../../../assets/guide/files-dark.png)

## Sprache

Die Oberfläche gibt es auf Deutsch und Englisch. Du kannst die Sprache auf der Anmeldeseite umschalten und später in den **Einstellungen** im Abschnitt **Sprache**. Die Sprache gilt auch für E-Mails, die PrivaSync dir schickt. Öffentliche Freigabeseiten haben eine eigene Sprachauswahl, damit auch Empfänger wählen können.

## Live-Aktualisierung

Die Dateiliste aktualisiert sich von selbst, wenn sich etwas ändert, zum Beispiel wenn eine Kollegin eine Datei hochlädt oder dein Desktop-Client eine Synchronisation abschließt. Du musst die Seite nicht neu laden. Die Schaltfläche **Aktualisieren** gibt es für den seltenen Fall, dass du die Aktualisierung erzwingen möchtest.
