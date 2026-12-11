---
title: Dateien und Ordner teilen
description: Teile mit anderen PrivaSync-Nutzern oder erstelle einen öffentlichen Link mit optionalem Passwort und Ablaufdatum.
sidebar:
  order: 3
---

Du kannst jede Datei und jeden Ordner auf zwei Arten teilen, und du kannst beide kombinieren.

- **Mit Personen**: Lade andere Nutzer deines PrivaSync-Servers ein. Sie bekommen Lesezugriff oder Lese- und Schreibzugriff, und der Ordner erscheint in ihrer eigenen Dateiansicht und in ihrem Desktop-Client.
- **Mit einem Link**: Erstelle einen öffentlichen Link, der ohne PrivaSync-Konto funktioniert. Du kannst ihn mit einem Passwort schützen und ablaufen lassen.

![Die Seite Freigaben mit Freigaben für Personen und öffentlichen Links](../../../../assets/guide/shares.png)

## Den Teilen-Dialog öffnen

Klicke in der Ansicht **Dateien** mit der rechten Maustaste auf die Datei oder den Ordner (oder öffne ihr Aktionsmenü) und wähle **Teilen**. Alternativ wählst du sie aus und klickst im Detailbereich auf **Teilen**. Unter Windows ergänzt der Desktop-Client das Explorer-Kontextmenü um **Teilen…**, was denselben Dialog in deinem Browser öffnet.

Der Dialog heißt **„Name“ teilen** und besteht aus zwei Teilen: den Personen mit Zugriff und **Allgemeiner Zugriff**.

## Mit Personen teilen

1. Wähle die Rolle im kleinen Dropdown im Suchfeld: **Kann ansehen** oder **Kann bearbeiten**. Dateien lassen sich nur zum Ansehen teilen, deshalb erscheint das Dropdown nur bei Ordnern.
2. Fang im Feld **Person hinzufügen…** an zu tippen und wähle den Nutzer aus den Ergebnissen.

Die Person wird sofort hinzugefügt und bekommt eine E-Mail, wenn dein Administrator E-Mail eingerichtet hat. Die Liste **Personen mit Zugriff** zeigt dich als **Besitzer** und alle, die du eingeladen hast.

| Rolle | Was die Person tun kann |
|---|---|
| **Kann ansehen** | Durchsuchen, in der Vorschau ansehen und herunterladen |
| **Kann bearbeiten** | Alles oben Genannte, außerdem hochladen, umbenennen, verschieben und löschen innerhalb des geteilten Ordners |

:::note
**Kann bearbeiten** gibt es nur für Ordner. Eine einzelne Datei kann nur zum Ansehen geteilt werden.
:::

Um die Rolle einer Person zu ändern, ein Ablaufdatum zu setzen oder den Zugriff zu entziehen, öffne das Dropdown neben ihrem Namen.

- Wechsle zwischen **Kann ansehen** und **Kann bearbeiten**.
- **Ablaufdatum festlegen…** beendet den Zugriff an einem Datum deiner Wahl. Die Liste zeigt dann *bis* zu diesem Datum.
- **Zugriff entfernen** hebt die Freigabe auf.

### Was die Personen sehen

Geteilte Ordner erscheinen in der Ansicht **Dateien** der Empfänger im Bereich **Mit mir geteilt**, neben ihren eigenen Ordnern. Sie verhalten sich wie normale Ordner, mit diesen Regeln.

- Die Dateien zählen zu **deinem** Speicherkontingent, nicht zu dem der Empfänger. Eine Datei, die eine Person aus einem geteilten Ordner löscht, landet in **deinem** Papierkorb.
- Ein geteilter Ordner kann von der Person, die ihn erhalten hat, nicht weitergeteilt werden.
- Der Empfänger kann **Geber-Info anzeigen** wählen, um zu sehen, wer geteilt hat, den Pfad, ob die Freigabe **Nur Lesen** oder **Lesen & Schreiben** ist und wann sie abläuft.
- Der Empfänger kann **Verlassen** wählen, um die Freigabe aus seiner Liste zu entfernen. Du wirst benachrichtigt, und die Person kommt nur über eine neue Einladung wieder hinein.

### Im Desktop-Client

Im Desktop-Client erscheint ein Ordner, der mit dir geteilt wurde, unter **Verfügbare Freigaben**. Er wird nicht automatisch synchronisiert. Wähle **Hinzufügen** und einen lokalen Ordner, um die Synchronisation zu starten. Es lassen sich nur Ordner synchronisieren, keine einzelnen geteilten Dateien. Ist die Freigabe schreibgeschützt, werden lokale Änderungen nicht hochgeladen. Wenn der Besitzer die Freigabe entfernt oder sie abläuft, verschwindet der Ordner aus der Liste des Clients, und die Dateien, die schon auf deinem Computer liegen, bleiben dort. Siehe die [Anleitung zum Desktop-Client](/priva-sync/de/guide/desktop-client/).

## Mit einem Link teilen

Such im Dialog **Allgemeiner Zugriff**. Der Wert steht zunächst auf **Nur eingeladene Personen**. Stell ihn auf **Jeder mit dem Link**, und PrivaSync erstellt den Link.

Pro Datei oder Ordner gibt es genau einen Link.

- **Kopiere den Link** mit dem Kopiersymbol neben dem Link oder mit **Link kopieren** unten.
- **Rolle des Links**: **Kann ansehen** oder **Kann bearbeiten** (nur Ordner). Wenn du die Rolle änderst, ändert sich die Link-Adresse, und die alte Adresse funktioniert nicht mehr. Schick die neue an alle, die sie brauchen.
- **Passwort verlangen**: Schalte das ein, um den Link zu schützen. Gib ein Passwort mit mindestens sechs Zeichen ein oder wähle **Erzeugen**, um ein zufälliges zu bekommen, und wähle dann **Speichern**. Gib das Passwort separat weiter, denn PrivaSync zeigt es nicht noch einmal an. Ein geschützter Link zeigt **Passwort gesetzt** mit der Option **Ändern**, und wenn du den Schalter ausschaltest, wird das Passwort entfernt.
- **Läuft ab**: Wähle **Nie**, **in 1 Tag**, **in 7 Tagen**, **in 30 Tagen** oder **Datum wählen…**. Eine Änderung des Ablaufs ändert die Link-Adresse nicht.

Um das Teilen zu beenden, stell **Allgemeiner Zugriff** zurück auf **Nur eingeladene Personen** und bestätige mit **Link deaktivieren**. Wer den Link noch hat, verliert den Zugriff.

### Was der Empfänger sieht

Wer den Link öffnet, landet auf einer schlichten Seite, ohne Anmeldung. Bei einem geschützten Link gibt er zuerst das **Passwort** ein und wählt **Öffnen**. Nach zu vielen falschen Versuchen muss er einen Moment warten, bevor er es erneut versuchen kann. Die Seite listet die Dateien auf und lässt ihn einzelne Dateien herunterladen oder für die gesamte Freigabe **Ordner herunterladen** bzw. **Alles herunterladen** wählen. Er kann zwischen hellem und dunklem Modus sowie zwischen Deutsch und Englisch wechseln. Ist der Link abgelaufen oder entfernt, sieht er **Link abgelaufen oder ungültig**.

## Alle deine Freigaben verwalten

Die Seite **Freigaben** in der Seitenleiste listet alles auf, was du geteilt hast, mit den Personen und dem öffentlichen Link zu jedem Element, der Rolle, dem Ablaufdatum und der Angabe, ob ein Link per Passwort geschützt ist. Suche mit **Freigaben durchsuchen…**, öffne mit **Verwalten** den Teilen-Dialog für ein Element oder entferne es mit **Löschen**. In der Dateiliste tragen geteilte Elemente ein kleines Abzeichen, **Geteilt mit** einer Person oder **Öffentlicher Link**, damit du auf einen Blick siehst, was geteilt ist.

:::caution
Ein öffentlicher Link gibt jedem Zugriff, der die Adresse kennt. Nutze ein Passwort und ein Ablaufdatum für alles, was nicht dauerhaft öffentlich sein soll. Entferne Links, die du nicht mehr brauchst.
:::
