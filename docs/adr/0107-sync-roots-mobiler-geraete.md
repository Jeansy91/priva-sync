# ADR-0107: Sync Roots mobiler Geräte tragen eine eigene Art

**Status:** Accepted
**Datum:** 2027-01-01

## Kontext

Die Android-App ([ADR-0094](0094-android-app-mit-flutter-im-eigenen-repo.md))
legt pro Telefon eine Sync Root mit dem Gerätenamen für das Kamera-Backup an.
Zwischen den normalen Sync-Ordnern ist nicht erkennbar, dass dahinter ein
mobiles Gerät steht. Am Namen lässt sich das nicht ablesen.

## Entscheidung

- `sync_roots.kind` ist `folder` (Vorgabe) oder `device`. Die Art wirkt nur auf
  die Darstellung: Freigaben, Papierkorb, Sync, WebDAV und Kontingent behandeln
  beide gleich.
- `GET /sync-roots` liefert `kind`. `POST` nimmt es optional an, `PATCH` ändert
  `name` und/oder `kind`. So kann die App eine Root, die sie auf einem älteren
  Server angelegt hat, nachträglich als Gerät kennzeichnen. Unbekannte Werte
  sind `400 INVALID_SYNC_ROOT_KIND`.
- Der Sidecar und die SSE-Events `sync_root_added` und `sync_root_renamed`
  führen die Art mit. Die Recovery liest eine fehlende Art als `folder`.
- Web und Desktop zeigen Geräte-Roots unter „Mobile Geräte“ mit Telefon-Symbol.
  Anlegen kann man sie dort nicht.
- Der Desktop speichert die Art nicht lokal, sondern nimmt sie aus der
  Serverliste. Sein lokales `sync_roots.kind` (`owned`/`mount`) bleibt davon
  unabhängig. „Sync-Ordner hinzufügen“ verwendet eine gleichnamige Geräte-Root
  nicht stillschweigend weiter.

## Konsequenzen

- Clients, die `kind` nicht kennen, sehen Geräte-Roots als normale Sync-Ordner;
  Umbenennen nur mit `name` bleibt gültig.
- Ein Server ohne `kind` ignoriert das Feld beim `POST`. Die App muss die Art
  nach einem Server-Update per `PATCH` nachtragen.
- Ohne Verbindung zum Server stehen Geräte-Roots im Desktop bei den Ordnern.
