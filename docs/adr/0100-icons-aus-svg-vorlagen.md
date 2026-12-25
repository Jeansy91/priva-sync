# ADR-0100: Icons aus SVG-Vorlagen, Tray-Icons in nativen Größen

**Status:** Accepted
**Datum:** 2026-12-25

## Kontext

Logo und Icons lagen nur als Rasterbilder vor. Der Desktop-Client bettete die
Tray-Icons als PNG mit 800×800 Pixeln ein, die Windows auf 16 Pixel
herunterrechnen musste. Dabei gingen die Symbole im Schloss und die Konturen
verloren.

## Entscheidung

- **SVG-Vorlagen** in `apps/desktop/src-tauri/icons/source/` sind die Quelle.
  `scripts/render-icons.mjs` erzeugt daraus alle Rasterdateien, jede direkt aus
  dem Vektor in ihrer Zielgröße. Die erzeugten Dateien bleiben eingecheckt.
- **Vereinfachte Zeichnung bis 32 Pixel:** Kleine Größen entstehen aus
  `tray-logo.svg`, größere aus `logo.svg`.
- **Tray-Icons in nativen Größen:** Je Zustand sind 16, 20, 24, 32 und 48 Pixel
  eingebettet. Windows bekommt die kleinste Größe, die `SM_CXSMICON` abdeckt,
  andere Systeme 48 Pixel.

Die Lucide-Icons des Explorer-Menüs bleiben unverändert (ADR-0082).

## Konsequenzen

- Eine Änderung am Logo beginnt an der SVG-Vorlage, danach läuft das Skript.
  `docs/social-preview.png` wird getrennt neu erzeugt
  (`docs/social-preview/README.md`).
- Das Skript nutzt `sharp` aus den Abhängigkeiten der Website.
- Die Größe wird beim Setzen des Icons gelesen. Ändert sich die Skalierung,
  greift sie erst beim nächsten Statuswechsel oder Menüaufbau.
