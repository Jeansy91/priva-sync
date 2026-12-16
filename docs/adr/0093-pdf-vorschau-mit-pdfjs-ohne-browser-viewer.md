# ADR-0093: PDF-Vorschau mit pdf.js, wo der Browser keinen PDF-Viewer hat

**Status:** Accepted
**Datum:** 2026-12-16

## Kontext

Die Web-Oberfläche zeigt PDFs in `PreviewDialog` als `blob:`-URL in einem
`<iframe>` und verlässt sich auf den eingebauten PDF-Viewer des Browsers.
Chrome und Edge unter Android haben keinen solchen Viewer
(`navigator.pdfViewerEnabled` ist dort `false`). Der Rahmen versucht dann einen
Download und zeigt nur „Dieser Inhalt ist blockiert“.

Der eingebaute Viewer am Desktop bringt Suche, Drucken und Textauswahl mit, die
ein eigener Viewer erst nachbauen müsste.

## Entscheidung

**1. pdf.js nur ohne eingebauten Viewer.** Ist `navigator.pdfViewerEnabled`
nicht `true`, rendert `PdfViewer` das PDF mit `pdfjs-dist` auf Canvas (eine
Seite pro Canvas, nur Seiten nahe am sichtbaren Bereich, Zoom per Knöpfen).
Sonst bleibt es beim `<iframe>`. Die Erkennung über die Browser-API ist
verlässlicher als User-Agent oder Bildschirmbreite.

**2. Lazy geladen.** `PdfViewer` und damit pdf.js kommen per `lazy()` in einen
eigenen Chunk; der Worker ist ein eigenes Asset. Desktop-Browser laden pdf.js
nie.

**3. Alles von der eigenen Origin, ohne WebAssembly.** Worker, CMaps und
Standard-Schriften liefert das Vite-Plugin `pdfjsAssets` unter `/pdfjs/` aus.
`useWasm: false` lässt pdf.js die JS-Fallbacks für JBIG2 und JPEG 2000 nutzen,
weil die CSP kein `'wasm-unsafe-eval'` erlaubt. Die CSP des Servers bleibt
dadurch unverändert. Preis: ohne qcms werden ICC-Farbräume etwas ungenauer
dargestellt.

**4. Fehler.** Beschädigte und passwortgeschützte PDFs zeigen je eine eigene
Meldung; eine Passwortabfrage gibt es nicht, die Datei lässt sich herunterladen.

## Konsequenzen

- Neue Abhängigkeit `pdfjs-dist` (Apache-2.0); das Web-Image enthält rund 460
  kleine Dateien unter `/pdfjs/`.
- Auf Mobilgeräten fehlen Suche, Textauswahl und Pinch-Zoom in der Vorschau.
- Ein späterer Wechsel auf pdf.js überall wäre eine Änderung an einer Stelle
  (`hasNativePdfViewer` in `PreviewDialog.tsx`).
