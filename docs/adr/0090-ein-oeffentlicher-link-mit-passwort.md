# ADR-0090: Ein öffentlicher Link pro Pfad, mit umschaltbarer Rolle und Passwort

**Status:** Accepted
**Datum:** 2026-12-02
**Löst teilweise ab:** [ADR-0015](0015-share-grants-and-public-dual-link.md) (Dual-Link-Teil)

## Kontext

ADR-0015 gab jedem Pfad bis zu zwei unabhängige öffentliche Links: einen Lese- und einen
Schreib-Link, jeweils mit eigenem Token und eigenem Ablauf. Im Freigabe-Dialog führte das
zu zwei Link-Blöcken, die Nutzer nebeneinander verwalten mussten. Ein Ablauf ließ sich nur
ändern, indem der Link neu erzeugt wurde, wodurch sich die URL änderte. Die Spalte
`shares.password_hash` existierte bereits (und wird in der Admin-Statistik gezählt), wurde
aber weder gesetzt noch geprüft.

Der Dialog wird vereinfacht: Personen einladen und ein „Allgemeiner Zugriff“ mit den
Stufen „nur eingeladene Personen“ oder „jeder mit dem Link“.

## Entscheidung

**Pro Pfad gibt es genau einen öffentlichen Link, dessen Rolle umschaltbar ist.**
`PUT /api/v1/sync-roots/{rootID}/public-link` mit
`{ path, can_write, expires_at, password? }` ist ein idempotenter Upsert auf dem
bestehenden Public-Aggregat:

- Die aktive Art (Schreiben bei `can_write`, sonst Lesen) behält ihren Token oder erhält
  einen neuen, falls sie noch keinen hat. Das Token der anderen Art und dessen Ablauf werden
  geleert; es gibt also immer höchstens einen gültigen Link. Ein Rollenwechsel macht die
  alte URL ungültig.
- Der Ablauf wird direkt am Link geändert, ohne neuen Token. `null` hebt das Limit auf.
- Schreibzugriff auf Datei-Freigaben bleibt abgelehnt (400), wie beim bisherigen
  Schreib-Link.
- Die Antwort ist die übliche Share-Darstellung plus `password_protected`. Das Feld steht
  auch in den Pfad-Einträgen von `GET /sync-roots/{rootID}/shares`. Der Hash wird nie
  ausgeliefert.
- `DELETE /api/v1/sync-roots/{rootID}/public-link?path=` entfernt das Aggregat samt
  Tokens und Passwort (idempotent, 204).

Die alten Endpunkte `POST`/`DELETE .../public-links` bleiben für ältere Desktop-Clients
unverändert bestehen. Das Datenmodell (Spalten `read_token`, `write_token`,
`*_expires_at`) bleibt, daher ist keine Migration nötig; der neue Pfad schreibt lediglich
nur noch eine der beiden Arten.

**Passwortschutz.** `password` fehlt: Passwort bleibt. `null` oder `""`: Passwort wird
entfernt. Sonst wird es (6 bis 256 Zeichen, sonst 400 `SHARE_PASSWORD_LENGTH`) mit Argon2id
(`auth.HashPassword`) in `shares.password_hash` gespeichert. Das Passwort wird nie
protokolliert.

Ist ein Passwort gesetzt, antworten die anonymen Endpunkte `GET /public/shares/{token}`,
`/entries` und `/download` mit 401 `SHARE_PASSWORD_REQUIRED`, solange kein gültiges
Freischalt-Cookie vorliegt. Die Ablaufprüfung (410) kommt vorher.

`POST /api/v1/public/shares/{token}/unlock` mit `{ password }` prüft das Passwort. Falsch:
401 `SHARE_PASSWORD_INVALID`. Unbekannter Token: 404, abgelaufen: 410, kein Passwort
gesetzt: 204. Bei Erfolg antwortet der Server mit 204 und einem Cookie:

- Name `psu_` plus die ersten 16 Hex-Zeichen von `sha256(token)`, Pfad
  `/api/v1/public/shares/{token}`, `HttpOnly`, `SameSite=Lax`, `Secure` nach derselben
  Regel wie die Auth-Cookies (TLS oder https-BaseURL), Max-Age 12 Stunden.
- Wert `<unix-ablauf>.<base64url(HMAC-SHA256(key, token|password_hash|ablauf))>`. Der
  Schlüssel leitet sich vom bestehenden JWT-Secret des Servers ab, das beim Verdrahten an
  den `ShareHandler` übergeben wird. Weil der Passwort-Hash in die Signatur eingeht, macht
  jede Passwortänderung oder -entfernung alte Cookies ungültig. Die Prüfung nutzt
  `hmac.Equal` und den Ablaufstempel.

Der Cookie-Pfad deckt auch `/download` ab, sodass einfache `<a href>`-Downloads der
öffentlichen Seite ohne zusätzlichen Header funktionieren. Es gibt keinen serverseitigen
Sitzungszustand.

**Rate-Limiting.** Der Unlock-Endpunkt hängt hinter einem Per-IP-Limiter mit denselben
Parametern wie der Login (5 pro Minute, Burst 5), aber mit eigenem Bucket, damit
Passwort-Raten auf einem Link niemanden vom Login derselben IP aussperrt.

## Konsequenzen

- Der Dialog zeigt genau einen Link; Rolle, Ablauf und Passwort sind ohne neue URL
  änderbar.
- Ein Rollenwechsel invalidiert die alte URL bewusst. Wer sie verteilt hat, muss die neue
  weitergeben.
- Altbestände mit zwei Tokens bleiben gültig, bis der Besitzer den Link mit dem neuen
  Endpunkt speichert; danach bleibt nur noch die aktive Art.
- Das Passwort schützt nur den Zugriff über den Link. Wer ein Cookie besitzt, bleibt bis zu
  dessen Ablauf freigeschaltet, außer das Passwort wird geändert.
- Neue Fehlercodes: `SHARE_PASSWORD_REQUIRED`, `SHARE_PASSWORD_INVALID`,
  `SHARE_PASSWORD_LENGTH`.
