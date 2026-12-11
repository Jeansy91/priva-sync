# ADR-0092: Projekt-Website und Handbuch mit Astro Starlight

**Status:** Accepted
**Datum:** 2026-12-11

## Kontext

PrivaSync hat bisher nur das README und die technische Doku unter `docs/`. Die
ist deutsch, für Entwickler geschrieben und nicht als Anleitung gedacht. Es
fehlen zwei Dinge: ein Ort, an dem sich jemand PrivaSync ansehen kann, ohne das
Repository zu klonen (Eindruck, Screenshots, wie es sich bedient), und ein
Handbuch für die Menschen, die es einrichten: Installation, Konfiguration,
Reverse-Proxy, Betrieb und Bedienung.

Die Zielgruppe ist vor allem der Administrator einer Selbst-Hosting-Instanz.
Die Seite soll modern aussehen, durchsuchbar sein, im hellen wie im dunklen
Modus funktionieren und auf Englisch und Deutsch erscheinen. Dafür darf kein
eigener Server nötig sein, und sie soll zur Version passen, die gerade
veröffentlicht ist.

## Entscheidung

**1. Astro Starlight im Ordner `website/`.** Starlight liefert Navigation,
Volltextsuche (Pagefind), Dark Mode, Sprachumschalter und Bearbeiten-Links
ohne eigene Infrastruktur. Die Startseite ist eine eigene, auf die
Produktdarstellung zugeschnittene Seite mit Astro-Komponenten, die Handbuch-
seiten sind Markdown. Die Akzentfarben kommen aus den Design-Tokens der App,
damit Seite und Produkt zusammenpassen. Die Seite ist zweisprachig (Englisch
als Wurzel, Deutsch unter `/de/`).

**2. Eigenes pnpm-Projekt neben dem Workspace.** `website/` hat ein eigenes
`pnpm-workspace.yaml` und eine eigene `pnpm-lock.yaml`, mit denselben
Supply-Chain-Regeln (`minimumReleaseAge`, `trustPolicy`, `blockExoticSubdeps`)
wie der Root-Workspace. Ein erster Versuch als Paket im Root-Workspace hat das
Image der Web-App gebrochen: Astro bringt `@types/node` mit, pnpm hat es über
die geteilte Lockfile auch an die vite/vitest-Peers von `apps/web` gehängt, und
deren Typprüfung schlug fehl. Die Website soll die App-Builds nicht berühren
können. Die angezeigte Version liest die Seite zur Build-Zeit aus
`apps/desktop/package.json`, der einen Quelle der Release-Version
([ADR-0054](0054-ein-lauf-pro-release.md)), ohne Netzwerkzugriff.

**3. Veröffentlichung auf GitHub Pages**, unter
`https://jeansy91.github.io/priva-sync/`.

**4. Der Deploy folgt dem Release und lässt sich von Hand auslösen.** Es bleibt
bei **einem** Workflow ([ADR-0044](0044-single-ci-workflow.md),
[ADR-0054](0054-ein-lauf-pro-release.md)); es gibt keine neue Workflow-Datei.
In `ci.yml` kommen zwei Jobs dazu:

- `website` baut die Seite bei jedem Lauf (auch in Pull Requests) und lädt das
  Ergebnis als Pages-Artefakt hoch. Ein kaputter Link oder Build fällt damit vor
  dem Merge auf.
- `website-deploy` hängt an `website` und `tag-release` und läuft nur auf
  `main`, und nur, wenn in diesem Lauf ein neuer Tag geschrieben wurde
  (`tagged == 'true'`) oder der Lauf ein manuelles `workflow_dispatch` ist. So
  zeigt die Seite nach jedem Release dessen Version, und der allererste Deploy
  lässt sich von Hand anstoßen. Berechtigungen (`pages: write`,
  `id-token: write`) und die Umgebung `github-pages` gelten nur für diesen Job.

Die beiden neuen Actions sind wie alle anderen auf den vollen Commit-SHA
gepinnt.

## GitHub Wiki aus denselben Seiten

Dieselben Markdown-Seiten werden zusätzlich als GitHub Wiki veröffentlicht.
Quelle bleibt allein `website/src/content/docs`; das Skript
`website/scripts/build-wiki.mjs` wandelt die Seiten in flaches GitHub-Markdown
um (Hinweisboxen werden zu GitHub-Alerts, Tabs zu Zwischenüberschriften,
interne Links und Bilder werden umgeschrieben; deutsche Seiten tragen das
Präfix `DE-`). Der Job `wiki-publish` im einen CI-Workflow läuft unter
denselben Bedingungen wie `website-deploy` (main, Release oder manueller Lauf)
und schreibt das Ergebnis in das Wiki-Repository. Im Job `website` läuft das
Skript bei jedem Lauf zur Probe in ein temporäres Verzeichnis, damit ein
Umwandlungsfehler schon die PR trifft.

- Das Wiki wird nur erzeugt, nie von Hand gepflegt. Manuelle Änderungen im Wiki
  werden beim nächsten Lauf überschrieben; Änderungen gehören per Pull Request
  in `website/src/content/docs`.
- Einmalige Handarbeit: Das Wiki-Repository entsteht erst, wenn in der
  GitHub-Oberfläche eine beliebige Seite angelegt wurde. Vorher gibt der Job
  eine Warnung aus und überspringt den Export, ohne den Lauf scheitern zu lassen.

## Verworfene Alternativen

- **VitePress.** Gut und schlank, aber Suche, Sprachumschalter,
  Seitenleisten-Autogenerierung und Komponenten für Anleitungen (Schritte,
  Hinweisboxen, Tabs) müssten wir stärker selbst zusammensetzen. Starlight hat
  sie fertig und lässt Raum für die eigene Startseite.
- **Docusaurus.** Schwerer (React-Laufzeit für jede Seite, größerer
  Abhängigkeitsbaum) und für eine Doku-Seite dieser Größe mehr Werkzeug als
  nötig. Jede zusätzliche Abhängigkeit geht durch unsere Supply-Chain-Prüfung.
- **Eigener Branch `gh-pages` oder eigener Workflow.** Ein zweiter Workflow
  bringt genau das zurück, was ADR-0044 und ADR-0054 abgeschafft haben:
  parallele Läufe auf demselben Commit und ein Veröffentlichungsweg neben den
  Gates. Ein Build-Artefakt im Repository wäre außerdem ein weiterer Ort, der
  veralten kann. Der Pages-Deploy per Artefakt kommt ohne beides aus.

## Konsequenzen

- Doku-Änderungen unter `website/` laufen durch dieselben Gates wie Code;
  veröffentlicht werden sie aber erst mit dem nächsten Release oder per
  manuellem Lauf. Ein Tippfehler-Fix erscheint also nicht sofort. Wer ihn
  eilig hat, startet `CI` auf `main` von Hand.
- Der Build-Job läuft bei jedem Push und jeder PR mit (etwa eine Minute); er
  ist unabhängig von den Test- und Security-Jobs und blockiert `tag-release`
  nicht.
- In den Repository-Einstellungen muss GitHub Pages mit der Quelle
  „GitHub Actions" aktiviert sein; das ist eine einmalige Handarbeit.
- Zwei Sprachen heißen zwei Fassungen jeder Seite. Fehlt eine Übersetzung,
  zeigt Starlight die englische Seite mit Hinweis.
- Die Seite ersetzt `docs/` nicht: die technische Doku und die ADRs bleiben
  dort die Quelle. Die Referenz-Seiten der Website verlinken auf sie.
