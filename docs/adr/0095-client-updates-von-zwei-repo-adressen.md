# ADR-0095: Client-Updates von zwei Repository-Adressen

**Status:** Accepted
**Datum:** 2026-12-23

## Kontext

Das Repository zieht von `Jeansy91/priva-sync` in die Organisation
`priva-sync` um. Installierte Desktop-Clients laden Updates nur von der fest
eingebauten alten Adresse
([ADR-0088](0088-client-updates-direkt-von-github-passend-zur-server-version.md))
und lehnen jede andere ab. Kündigt der Server sofort die neue an, erhalten
diese Clients keine Updates mehr.

Identifier und Update-Endpunkt
([ADR-0087](0087-app-identifier-und-update-endpunkt.md)) hängen nicht an der
Repository-Adresse. Den Umzug als offene Folge nennt bereits
[ADR-0094](0094-android-app-mit-flutter-im-eigenen-repo.md).

## Entscheidung

- Clients ab 0.18.5 akzeptieren Release-Assets von beiden Adressen
  (`Jeansy91/priva-sync` und `priva-sync/priva-sync`). Die Liste ist fest im
  Code; alle übrigen Prüfungen bleiben unverändert.
- Der Server kündigt weiterhin die alte Adresse an (`clientrelease.RepoURL`).
  GitHub leitet sie nach dem Transfer weiter.
- Unter `Jeansy91` darf nie wieder ein Repository namens `priva-sync` entstehen
  (auch kein Fork), denn das beendet die Weiterleitungen von GitHub.
- Der App-Identifier `io.github.jeansy91.privasync` bleibt (ADR-0087).

## Verworfen

- **Den Server sofort umstellen:** Clients bis 0.18.4 kämen nicht mehr an
  Updates.
- **Die Adresse konfigurierbar machen:** widerspricht ADR-0088.

## Konsequenzen

- Ein späteres Release darf `RepoURL` auf die neue Adresse stellen. Ein Client,
  der bis dahin weder 0.18.5 noch eine neuere Version installiert hat, muss
  dann von Hand aktualisiert werden.
- Die Updater-Signatur bleibt die zweite Schranke.

## Nachtrag (0.18.9)

Der Umzug kommt mit 0.18.9. Der Server kündigt weiter die alte Adresse an, weil
sie für alle Clients funktioniert, solange GitHub sie weiterleitet. Nicht
weitergeleitet werden das Server-Image (neu `ghcr.io/priva-sync/privasync-server`)
und die Website (neu `priva-sync.github.io`).
