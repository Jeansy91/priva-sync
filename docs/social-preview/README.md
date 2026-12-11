# Social preview image

`social-preview.svg` is the source of the GitHub social preview (1280x640),
rendered to `docs/social-preview.png`. It uses the light theme of the app and
website and references the logo, a screenshot and the Inter font files by
relative path.

## Re-render

From the repo root (requires `playwright` with Chromium):

    node docs/social-preview/render.mjs

## Upload

GitHub has no API for this. Upload `docs/social-preview.png` manually under
repository Settings -> General -> Social preview.
