---
title: Office documents
description: Open and edit Word, Excel and PowerPoint files in the browser with an external OnlyOffice-compatible document server.
sidebar:
  order: 6
---

PrivaSync can render and, where the format allows, edit Office documents in the web file browser. It does not bundle an editor. Instead it connects to an **external, OnlyOffice-compatible document server** that you operate separately (for example OnlyOffice Document Server or Euro-Office). The feature is off until you configure it.

## What it supports

- Opening text documents, spreadsheets and presentations: OOXML (DOCX, XLSX, PPTX), OpenDocument formats and legacy binary formats.
- **Editing and saving back** for formats the document server edits natively and can write back unchanged: OOXML without macros and OpenDocument.
- **View only** for everything else, for example legacy binary formats and macro-enabled OOXML (`docm`, `xlsm`, `pptm`). The server opens them but would drop the macros on save, so editing is deliberately disabled.
- PDFs, text and markup files, EPUB and images use PrivaSync's own viewers.
- Editing follows the normal permissions: owners can edit their files, recipients of a shared folder only with write permission.

Saved edits go through the normal upload pipeline, so they create a new version, appear in the sync and are recorded in the [audit log](/priva-sync/admin/users-and-quotas/) as "Office document saved".

## Configure

Set both values in `.env` and restart:

```ini
DOCUMENT_SERVER_URL=https://office.example.com
DOCUMENT_SERVER_JWT_SECRET=<same secret as in the document server, at least 32 characters>
```

Leave both empty to keep the feature off. Setting only one of them stops the server at startup.

:::caution[The three common mistakes]
1. **`DOCUMENT_SERVER_URL` is the base URL without a path.** The web interface appends `/web-apps/apps/api/documents/api.js` itself. If you enter the full script path it is duplicated, the request fails with 404 and the viewer reports the format as unsupported.
2. **`BASE_URL` must be reachable from the document server**, not only from the browser. The document server downloads the file itself from `{BASE_URL}/office/documents/{token}` and posts edits back to the same host. Never use `localhost` unless both run on the same machine and network namespace.
3. **The JWT secret must be identical on both sides.** Use `openssl rand -hex 32`. It is intentionally separate from `JWT_SECRET`.
:::

A way to remember it: `DOCUMENT_SERVER_URL` is the browser's view, `BASE_URL` is the document server's view.

## Security notes

- The document server fetches files through short-lived, single-document tokens (5 minutes), so it needs no account on PrivaSync.
- The shared JWT secret only signs the editor configuration. Saving back uses a separate key that the server derives from `JWT_SECRET` and that never leaves PrivaSync.
- After upgrading from a version before editing was introduced, open editor sessions have to be reopened once.
- Run the document server on its own host name with HTTPS. The browser embeds it, so mixing HTTP and HTTPS will be blocked.

## Troubleshooting

| Symptom | Likely cause |
| --- | --- |
| "Not supported" for every document | Wrong `DOCUMENT_SERVER_URL` (path included, unreachable, wrong scheme) |
| Editor opens but shows a download or load error | The document server cannot reach `BASE_URL` |
| Editor refuses the configuration | JWT secrets differ |
| Document opens read-only | Format is view-only, or the user has no write permission |
| Server does not start | Only one of the two values is set, secret shorter than 32 characters |
