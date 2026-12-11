---
title: Resolving conflicts
description: What a sync conflict is, why PrivaSync never loses a version, and how to resolve conflicts in the web interface or the desktop client.
sidebar:
  order: 4
---

A **conflict** happens when the same file is changed in two places before the changes have met, for example when you edit a document on your laptop while you are offline and a colleague edits it on the server.

Most sync tools silently let one version win. PrivaSync does not. **No version is ever thrown away.** One version stays at the original path and the other is saved right next to it as a copy with `.conflict` in its name, for example `report.conflict-<timestamp>.docx`. You decide later which one to keep, and nothing is lost in the meantime, even if you wait for weeks.

:::note
If two clients upload exactly the same content, that is not a conflict. PrivaSync notices that the files are identical and simply keeps one.
:::

![Resolving a conflict with a side-by-side comparison](../../../assets/guide/conflict-resolve.png)

## Where you notice a conflict

- The **Conflicts** page in the web interface lists them. If everything is fine, it says **No open conflicts**.
- The desktop client shows **Conflict** as its status, adds an entry to the tray menu, and lists them on its **Conflicts** page under **Sync conflicts**.
- If your administrator has set up e-mail, you can also be notified by e-mail. Conflict e-mails are sent as a daily summary rather than one message per file.

A conflict copy takes up space, so it counts towards your [storage quota](/priva-sync/guide/trash/) until you resolve it.

## Resolve a conflict in the web interface

1. Open **Conflicts** in the sidebar. **Open** conflicts are listed first, and **Resolved** ones below.
2. Choose **Resolve** next to the file. You can also choose **Download** to look at the conflicting version on your computer first.
3. In the **Resolve conflict** dialog you see both versions next to each other, with their exact size and modification date. The differences are highlighted. If size and date match, PrivaSync tells you that the content is most likely the same.
4. For text files, choose **Show comparison** to see a line-by-line comparison. For common image formats up to 25 MB, the dialog shows both images side by side. Binary files and files over 1 MB cannot be compared as text.
5. Pick what should happen.

| Choice | Result |
|---|---|
| **Keep current** | The current version stays and the conflicting version is discarded. |
| **Take conflicting version** | The conflicting version replaces the current one. |
| **Keep both** | The conflicting version becomes its own file, and nothing is discarded. |

The names in the dialog are **Current version** and **Conflicting version**. When you are not sure, **Keep both** is always the safe choice, because you can delete a file later but cannot get a discarded one back.

## Resolve a conflict in the desktop client

When the desktop client finds a conflict, it keeps the server version at the original path and puts your local version next to it as a `.conflict` copy. Open the **Conflicts** page from the header, find the file under **Sync conflicts** and choose **Resolve…**. The dialog is the same as in the web interface, with different labels.

| Choice | Result |
|---|---|
| **Keep server version** | The local conflict copy is deleted. |
| **Take local version** | Your local version replaces the file and is uploaded. |
| **Keep both** | The conflict copy becomes its own file. |

The same page lists **Sync failures**, which are files that could not be synchronised yet. PrivaSync keeps retrying them with increasing pauses, and **Retry now** tries again straight away. On Windows you can also choose **Resolve conflict** in the Explorer right-click menu.

## Tips to avoid conflicts

- Let the desktop client finish syncing before you turn off your computer or edit a file elsewhere.
- Agree with your colleagues who edits a shared document, or use the [office editor](/priva-sync/guide/office-documents/) so you work on one copy.
- Applications that keep a database file open, such as some Access or Legacy Family Tree files, are uploaded only after they are closed, so that PrivaSync never copies a half-written file.
