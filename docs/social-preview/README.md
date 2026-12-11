# Social preview images

Source files for the GitHub social preview (1280x640) in three variants:

- `dark-hero.svg` / `.png`: dark theme, text left, app screenshot right.
- `light.svg` / `.png`: same composition in the light theme.
- `dark-centered.svg` / `.png`: minimal centered variant, no screenshot.

The SVGs reference the logo, screenshots and Inter font files by relative path.

## Re-render

From the repo root (requires `playwright` with Chromium):

    node docs/social-preview/render.mjs

This writes `<name>.png` next to each SVG.

## Upload

GitHub has no API for this. Upload the chosen PNG manually under
repository Settings -> General -> Social preview.
