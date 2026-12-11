# PrivaSync website and handbook

Astro Starlight site published to GitHub Pages (ADR-0092). The Markdown under
`src/content/docs` is the single source for the website and for the GitHub Wiki.

## Commands

The website is its own pnpm project with its own lockfile, outside the root workspace. Run the commands inside `website/`:

```bash
pnpm install
pnpm dev      # dev server
pnpm build    # production build into website/dist
```

## Structure

- `src/content/docs/` English pages (`getting-started/`, `admin/`, `guide/`, `reference/`) and the landing page `index.mdx`.
- `src/content/docs/de/` German pages with the same layout.
- `src/components/` landing page components, `src/assets/` images, `src/styles/` custom CSS.
- `scripts/build-wiki.mjs` GitHub Wiki export.

## Languages

English is the default locale (no URL prefix); German lives under `/de/`.
Add a page in both languages with the same file name. A missing translation
falls back to the English page with a notice. Sidebar order comes from
`sidebar.order` in the frontmatter.

## GitHub Wiki export

```bash
node website/scripts/build-wiki.mjs <outDir>
```

Generates a flat wiki (`Admin-Installation.md`, `DE-Admin-Installation.md`,
`Home.md`, `_Sidebar.md`, `_Footer.md`, `images/`) from the same pages and
wipes `<outDir>` first, except `.git`. The CI job `wiki-publish` runs it on
release and pushes the result to the wiki repository. The wiki is generated
only: edits made there are overwritten, so change the pages here instead.
The wiki repository must be initialised once by creating any page in the
GitHub UI.
