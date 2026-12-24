# ADR-0099: Lokale Dateien in jeder Unicode-Schreibweise finden

**Status:** Accepted
**Datum:** 2026-12-24

## Kontext

Der Client speichert Zeilen und Server-Pfade in NFC. Dateien, die von einem Mac
stammen, heißen auf der Platte oft in NFD, und für Windows und Linux sind das
verschiedene Namen. Den lokalen Pfad bildete der Client durch Anhängen des
NFC-Pfads an den Sync-Ordner und fand solche Dateien nicht. Der Walk merkte sie
vor, der Upload hielt sie für verschwunden und schickte ein DELETE, der Server
antwortete 404, und alle 20 Minuten begann es von vorn. Die Datei wurde nie
hochgeladen; hätte der Server unter dem Pfad eine gehabt, wäre sie gelöscht
worden. Dasselbe galt für alles unterhalb eines Ordners mit NFD-Namen.

## Entscheidung

- **Der Server sieht weiter NFC.** Nur lokal wird der Name verwendet, der auf
  der Platte steht. Jeder Weg von einem Zeilen- oder Server-Pfad zum lokalen
  Pfad läuft über eine Auflösung: exakte Schreibweise zuerst, sonst je
  Bestandteil die NFD-Form, sonst ein Verzeichnis-Listing nach dem Namen mit
  gleicher NFC-Form. ASCII-Pfade bleiben ein einfaches Anhängen.
- **Kein Fehler ist eine Löschung.** Nur „nicht vorhanden“ zählt als weg.
  Antwortet das Dateisystem anders, wird nichts gelöscht und später erneut
  versucht.
- **Zwei Schreibweisen nebeneinander:** Beide ergeben dieselbe Zeile. Sie steht
  für die exakte NFC-Form, sonst für die NFD-Form. Die andere wird nicht
  synchronisiert, nur im Log gemeldet.
- **NFD-Pfade vom Server** bleiben, wie sie sind, und haben eine eigene Zeile.
  Die Datei dieser Zeile wird keiner NFC-Zeile zugeordnet. Umgekehrt wird ein
  neuer NFD-Server-Pfad übersprungen, wenn er auf die Datei einer NFC-Zeile
  fiele. Der Produktivserver hatte bei der Entscheidung keinen solchen Pfad.
- **Umbenennen nur in der Schreibweise** (NFD nach NFC oder zurück) ist weder
  Löschung noch Verschiebung.
- **Über eine andere Schreibweise** wird keinem Link gefolgt, der aus dem
  Sync-Ordner hinausführt.

## Verworfen

- **Namen auf der Platte nach NFC umbenennen:** Der Client würde ungefragt
  Dateien des Nutzers ändern. Projekte, Verknüpfungen und Programme, die den
  alten Namen gespeichert haben, fänden sie nicht mehr, und ein anderes
  Werkzeug, etwa ein Abgleich mit einem Mac, könnte den NFD-Namen wiederholen.
- **Den Server-Pfad in NFD senden:** Andere Clients bekämen je nach Herkunft
  verschiedene Namen für dieselbe Datei.
- **Die Schreibweise je Zeile in der Datenbank merken:** Migration und Pflege
  bei jeder Umbenennung, für etwas, das das Dateisystem beantwortet.

## Konsequenzen

- Verzeichnisse werden nur für Pfade mit Zeile gelistet. Ohne Zeile (jeder
  erste Download) genügen zwei `stat`: Dort kann nichts als gelöscht gelten.
  Eine gemischte Schreibweise wird dann nicht gefunden, und neben ihr entsteht
  die NFC-Datei.
- Fehlen sehr viele Pfade mit Zeile und Nicht-ASCII-Zeichen in einem großen
  Ordner (Massenlöschung), wächst der Aufwand weiter quadratisch. Ein
  Zwischenspeicher über Aufrufe hinweg wurde verworfen: Ein veralteter Stand
  könnte eine vorhandene Datei für gelöscht halten.
- Die nicht synchronisierte zweite Schreibweise erscheint nicht in der
  Oberfläche.
- Der Server normalisiert selbst nicht. NFD-Pfade können weiter über andere
  Wege entstehen, etwa die Weboberfläche.
