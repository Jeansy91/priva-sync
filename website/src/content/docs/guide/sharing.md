---
title: Sharing files and folders
description: Share with other PrivaSync users or create a public link with an optional password and expiry date.
sidebar:
  order: 3
---

You can share any file or folder in two ways, and you can combine them.

- **With people**: invite other users of your PrivaSync server. They get read-only or read and write access, and the folder shows up in their own file view and in their desktop client.
- **With a link**: create one public link that works without a PrivaSync account. You can protect it with a password and let it expire.

![The Shares page with shares for people and public links](../../../assets/guide/shares.png)

## Open the share dialog

In the **Files** view, right-click the file or folder (or open its actions menu) and choose **Share**. You can also select it and choose **Share** in the detail panel. On Windows, the desktop client adds **Share…** to the Explorer context menu, which opens the same dialog in your browser.

The dialog is called **Share "name"** and has two parts, the people with access and **General access**.

## Share with people

1. Choose the role in the small drop-down inside the search field: **Can view** or **Can edit**. Files can only be shared for viewing, so the drop-down only appears for folders.
2. In the field **Add people…**, start typing and pick the user from the results.

The person is added right away, and they receive an e-mail if your administrator has set up e-mail. The list **People with access** shows you as the **Owner** and everyone you invited.

| Role | What the person can do |
|---|---|
| **Can view** | Browse, preview and download |
| **Can edit** | Everything above, plus upload, rename, move and delete inside the shared folder |

:::note
**Can edit** is only available for folders. A single file can be shared for viewing only.
:::

To change a person's role, set an expiry date or take access away, open the drop-down next to their name.

- Switch between **Can view** and **Can edit**.
- **Set expiry date…** lets access end on a date you pick. The list then shows *until* that date.
- **Remove access** takes the share away.

### What people see

Shared folders appear in the recipient's **Files** view in the **Shared with me** section, next to their own folders. They behave like an ordinary folder, but with these rules.

- The files count towards **your** storage quota, not theirs. A file a person deletes from a shared folder goes into **your** trash.
- A shared folder cannot be re-shared by the person who received it.
- The recipient can choose **Show owner info** to see who shared it, the path, whether it is **Read only** or **Read & write** and when it expires.
- The recipient can choose **Leave** to remove the share from their list. You are notified, and they can only come back through a new invitation.

### In the desktop client

In the desktop client, a folder that was shared with you appears under **Available shares**. It is not synced automatically. Choose **Add** and pick a local folder to start syncing it. Only folders can be synced, not single shared files. If the share is read-only, local changes are not uploaded. When the owner removes the share or it expires, the folder disappears from the client's list, and the files that are already on your computer stay there. See the [desktop client guide](/priva-sync/guide/desktop-client/).

## Share with a link

In the dialog, find **General access**. It starts as **Only invited people**. Change it to **Anyone with the link** and PrivaSync creates the link.

There is exactly one link per file or folder.

- **Copy the link** with the copy icon next to the link or with **Copy link** at the bottom.
- **Link role**: **Can view** or **Can edit** (folders only). Changing the role changes the link address, so the old address stops working. Send the new one to the people who need it.
- **Require password**: turn this on to protect the link. Enter a password of at least six characters, or choose **Generate** to get a random one, then choose **Save**. Share the password separately, because PrivaSync does not show it again. A protected link shows **Password set** with a **Change** option, and turning the switch off removes the password.
- **Expires**: choose **Never**, **in 1 day**, **in 7 days**, **in 30 days**, or **Pick a date…**. Changing the expiry does not change the link address.

To stop sharing, switch **General access** back to **Only invited people** and confirm **Disable link**. Anyone who still has the link loses access.

### What the recipient sees

Anyone who opens the link lands on a simple page, with no sign-in. For a protected link they first enter the **Password** and choose **Open**. After too many wrong attempts they have to wait a moment before they can try again. The page lists the files and lets them download single files, or choose **Download folder** or **Download all** for the whole share. They can switch between light and dark mode and between German and English. If the link is expired or removed, they see **Link expired or invalid**.

## Manage all your shares

The **Shares** page in the sidebar lists everything you have shared, with the people and the public link for each item, the role, the expiry date and whether a link is protected by a password. Search with **Search shares…**, use **Manage** to open the share dialog for an item, or remove it with **Delete**. In the file list, shared items carry a small badge, **Shared with** a person or **Public link**, so you can see at a glance what is shared.

:::caution
A public link gives access to everyone who has the address. Use a password and an expiry date for anything that is not meant to be public for long. Remove links you no longer need.
:::
