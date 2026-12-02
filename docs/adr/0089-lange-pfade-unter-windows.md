# ADR-0089: Lange Pfade unter Windows

**Status:** Accepted
**Datum:** 2026-12-01

## Kontext

Windows begrenzt Pfade klassisch auf `MAX_PATH` (260 Zeichen). Längere Pfade
funktionieren nur, wenn die Maschine die Richtlinie `LongPathsEnabled`
(`HKLM\SYSTEM\CurrentControlSet\Control\FileSystem`, DWORD) gesetzt hat und das
Programm in seinem Manifest `longPathAware` erklärt. Der Desktop-Client meldet
Server-Pfade, deren lokaler Pfad länger als 255 Zeichen wird, als nicht
blockierende Pfad-Warnung (`path_too_long`); die Datei wird trotzdem
synchronisiert.

## Entscheidung

**Manifest.** Die Desktop-Exe bettet ein eigenes Manifest ein
(`apps/desktop/src-tauri/windows-app-manifest.xml`): die Common-Controls-v6-
Abhängigkeit aus Tauris Standardmanifest plus `longPathAware = true`.

**Prüfung.** `long_paths::enabled()` liest `LongPathsEnabled` live aus der
Registry, bei jeder Server-Änderung erneut, damit eine manuelle Änderung ohne
Neustart greift. Ist die Option aktiv, gilt als Grenze die NTFS-Obergrenze von
32 767 Zeichen; die Warnung `path_too_long` entfällt damit praktisch.
Blockierende Probleme (ungültige Zeichen, Groß-/Kleinschreibungs-Kollision)
werden unverändert gemeldet.

**Aktivierung aus der App.** Ist die Option aus, bietet die Warnung einen
Button an. Er startet `%SystemRoot%\System32\reg.exe` (absoluter Pfad, keine
Suche über `PATH`) per `ShellExecuteExW` mit dem Verb `runas`; Windows fragt
über die Benutzerkontensteuerung nach Administratorrechten. Die App selbst
läuft weiter ohne erhöhte Rechte. Ein abgelehnter UAC-Dialog gilt als Abbruch,
nicht als Fehler. Danach liest die App den Wert erneut und meldet nur Erfolg,
wenn er wirklich gesetzt ist. Programme, die schon laufen (auch der Explorer),
übernehmen die Option erst nach ihrem Neustart. Die Oberfläche zeigt zusätzlich
die manuellen Wege (Gruppenrichtlinie, PowerShell als Administrator).

**Darstellung.** Pfad-Warnungen werden pro Code gebündelt: eine Karte je Code
mit Anzahl, aufklappbarer Dateiliste (höchstens 100 Zeilen) und „Alle
ausblenden“. Zähler im Kopf und im Tab zählen jede Gruppe einmal.

## Konsequenzen

- Hunderte gleichartige Warnungen erscheinen als eine Karte.
- Die App ändert auf Wunsch eine maschinenweite Einstellung; das geschieht nur
  nach ausdrücklichem Klick und Bestätigung im UAC-Dialog.
- Auf Linux und macOS gibt es die Prüfung nicht; `enabled()` liefert dort immer
  `true`.
