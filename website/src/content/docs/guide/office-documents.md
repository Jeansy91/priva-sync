---
title: Office documents
description: Open and edit Word, Excel, PowerPoint and OpenDocument files in the browser when your administrator has connected a document server.
sidebar:
  order: 9
---

PrivaSync can show and edit office documents right in your browser, without downloading them. This works when your administrator has connected an **office document server** (an OnlyOffice-compatible server) to PrivaSync. If it is not set up, office files can still be stored, synced and downloaded as usual, but opening one shows **No preview available for this format**. Ask your administrator, or see the [administrator handbook](/priva-sync/admin/installation/).

## Open a document

In the **Files** view, double-click a document or choose **View** in its menu. The document opens in a viewer on top of your file list.

PrivaSync recognises many formats, among them:

- **Text documents**: DOCX, DOC, ODT, RTF and similar
- **Spreadsheets**: XLSX, XLS, ODS and similar
- **Presentations**: PPTX, PPT, ODP and similar

PDF files, plain text, CSV, Markdown and e-books use PrivaSync's own viewers, not the document server.

The [Android app](/priva-sync/guide/android-app/) opens office documents too. The phone must be able to reach the document server.

## Edit a document

If you have write access, the document opens in editing mode. Changes are saved back into PrivaSync automatically, and the file is updated for everyone, including your synced computers.

Editing works for modern formats that can be saved back without loss: **DOCX, XLSX and PPTX** without macros, and the **OpenDocument** formats (ODT, ODS, ODP). Other formats, such as old `.doc` files or documents with macros (`.docm`, `.xlsm`), open **read-only** so that their contents are never changed by a format conversion. To edit one of those, download it and open it in your own office program.

The document also opens read-only if you only have **Can view** access to the folder it is in.

See [Sharing](/priva-sync/guide/sharing/) for how roles work.

## If two people edit at once

If the file changed on the server in the meantime, for example because someone saved a newer version from another computer, PrivaSync does not overwrite anything. It handles the save like any other conflict and keeps both versions. You can then compare and decide in the [Conflicts page](/priva-sync/guide/conflicts/).

## Tips

- Save from within the editor and give it a moment before you close the tab.
- Every save appears in your administrator's audit log as **Office document saved**.
- The editor is a separate service. If it is temporarily unreachable, you see **No preview available for this format** instead of the document. Try again later or download the file.
