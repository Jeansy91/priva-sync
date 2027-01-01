---
title: Using the web interface
description: Sign in, browse, upload, search and preview your files in the PrivaSync web UI.
sidebar:
  order: 1
---

The web interface is the quickest way to get to your files from any browser. You do not have to install anything. Open the address of your PrivaSync server, for example `https://cloud.example.com`, and sign in.

![The PrivaSync files view with folder tree and detail panel](../../../assets/guide/files-light.png)

## Signing in

On the sign-in page you have three options.

- **Username and password.** Enter both and choose **Sign in**. Tick **Stay signed in** if you are on a device that only you use.
- **Two-factor code.** If you turned on two-factor authentication, PrivaSync asks for the **Authenticator code** next. Lost your phone? Choose **Use backup code** instead. Each backup code works only once. See [Account and security](/priva-sync/guide/account-security/).
- **Passkey.** Choose **Sign in with passkey** to sign in with a fingerprint, face recognition or a security key, without typing a password. You need to add a passkey in your settings first.

Forgot your password? Choose **Forgot password?**, enter your e-mail address and PrivaSync sends you a reset link that is valid for one hour. This needs the administrator to have set up outgoing e-mail.

:::note
There is no public sign-up. Your administrator creates your account, and you receive an e-mail with a link to choose your own password. The first time a brand new server starts, the administrator sees the **Initial setup** page instead. See the [installation guide](/priva-sync/admin/installation/).
:::

## The layout

The sidebar on the left takes you to the main areas.

| Entry | What you find there |
|---|---|
| **Files** | Your sync folders and the folders shared with you |
| **Shares** | Everything you have shared with other people or through links |
| **Conflicts** | Sync conflicts that need a decision, see [Conflicts](/priva-sync/guide/conflicts/) |
| **Trash** | Deleted files you can still restore, see [Trash and storage](/priva-sync/guide/trash/) |
| **Settings** | Profile, password, two-factor, passkeys, language and appearance |
| **Download Client** | Download links for the desktop client |

The **Storage** indicator in the sidebar shows how much of your quota you use. If your account has an administrator role, an **Administration** section appears as well.

## Sync folders

Everything you store in PrivaSync lives in a **sync folder**. A sync folder is a top-level folder, for example *Documents* or *Photos*. Each one can be mirrored to your computers with the [desktop client](/priva-sync/guide/desktop-client/).

If you have none yet, the files view says **No sync folder yet**. Choose **New sync folder**, enter a name and choose **Create**.

The files view groups what you see into sections:

- **Own** are your sync folders.
- **Mobile devices** are sync folders that belong to a phone or tablet, such as the camera backup of the [Android app](/priva-sync/guide/android-app/). They carry a phone icon and otherwise behave like any other sync folder. The section only appears once there is such a device.
- **Shared with me** are folders other people have shared with you. See [Sharing](/priva-sync/guide/sharing/).

## Browsing your files

### Table or grid

Switch between **Table** and **Grid** with the view switcher in the toolbar. The table shows **Name**, **Size** and **Modified**, and you can sort by clicking a column header or by using **Sort by**. The grid shows large thumbnails and suits photos and other images. PrivaSync remembers your choice.

![Files in the grid view with thumbnails](../../../assets/guide/files-grid-light.png)

### Folder tree

The tree on the left lists your sync folders and opens sub-folders as you expand them. Drag the edge of the sidebar to resize it. If you prefer a cleaner view, you can turn the tree off in **Settings** under **File tree**.

Right-click a folder in the tree, or press Shift+F10 while it has focus, to open its menu. In the folder you are currently working in you get the same actions as in the file list, such as **New folder**, **Upload**, **Share**, **Rename**, **Move**, **Copy** and **Delete**. For folders in other sync folders the menu offers **Open**, **Download as ZIP**, **Share**, **Show in local folder**, **New folder** and **Upload**. A sync folder at the top of the tree has the same menu as in the list of sync folders, and a folder shared with you can be left from there.

### Detail panel

Select a file or folder and choose **Show details** to open the detail panel on the right. It shows the type, size, modification time, path, owner and who **Last modified by**. For shared items it also shows who can read and who can write. The panel has shortcuts for **Share**, **Download** and **Open preview**. Choose **Hide details** to close it.

### Selecting several items

Select items one by one, hold the mouse button and drag a rectangle around them (lasso), or press `Ctrl+A` (`Cmd+A` on macOS) to select everything visible. A bar appears with **Move**, **Download** and **Delete** for the whole selection. `Esc` clears the selection and the `Delete` key opens the delete dialog.

### Everyday actions

Right-click a file or folder, or use its actions menu, to **Open**, **Download**, **Share**, **Rename**, **Copy** or **Delete**. Folders can also be downloaded with **Download as ZIP**, and you can create a **New folder** from the same menu. Text files have an **Edit** action that opens a built-in editor.

Deleting moves the item to the [trash](/priva-sync/guide/trash/). You can restore it from there.

## Uploading

There are three ways to upload.

1. **Drag and drop.** Drop files or whole folders anywhere in the file list. PrivaSync shows **Drop files to upload** while you drag.
2. **Upload button.** Open the **Upload** menu and choose **Upload files** or **Upload folder**.
3. **Empty folder.** In an empty folder you can simply click the area or drop files into it.

An **Uploads** panel shows progress and reports each file as **Done** or with an error. If an upload is rejected because you have run out of space, free up room in the trash or ask your administrator for a larger quota.

:::tip
The web interface is great for the occasional upload. For large files, big folders and unreliable connections, use the [desktop client](/priva-sync/guide/desktop-client/). It uploads big files in chunks, resumes after an interruption and picks up changes on its own.
:::

Your administrator may have set a maximum file size for uploads.

## Searching

Use the search field in the toolbar. Inside a sync folder it searches that folder. On the top level it says **Search across all sync roots…** and searches all your folders, including the ones shared with you. Results are grouped by sync folder, and **Load more** shows further matches. Choose **Clear search** to go back.

## Previewing files

Double-click a file or use **View**, **Play** or **Read** to open it without downloading it first. The built-in viewers cover:

- Images, including HEIC and TIFF, with a gallery you can page through
- PDF documents
- Video and audio, with a playlist for audio
- Text and code, with an editor
- E-books (EPUB) and comics (CBZ and CBR)
- ZIP archives (**Show contents**)
- 3D models and fonts
- Office documents, if your administrator connected a document server, see [Office documents](/priva-sync/guide/office-documents/)

If there is no viewer for a format, PrivaSync says **No preview available for this format** and you can download the file instead.

## Dark mode

Open **Settings** and choose an option under **Appearance**: **Light**, **Dark** or **System**. **System** follows the setting of your device.

![The files view in dark mode](../../../assets/guide/files-dark.png)

## Language

The interface is available in German and English. You can switch the language on the sign-in page, and later under **Settings** in the **Language** section. The language also applies to e-mails PrivaSync sends you. Public share pages have their own language picker, so recipients can choose too.

## Live updates

The file list updates by itself when something changes, for instance when a colleague uploads a file or your desktop client finishes a sync. You do not have to reload the page. The **Refresh** button is there for the rare case that you want to force it.
