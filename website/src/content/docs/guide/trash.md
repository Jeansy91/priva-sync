---
title: Trash and storage
description: How the PrivaSync trash works, how to restore deleted files and why deleted files still count towards your quota.
sidebar:
  order: 5
---

When you delete a file or folder in PrivaSync, it does not disappear. It moves to the **Trash**, where you can restore it. The same happens when a deletion on your computer is synced to the server.

![The trash with storage usage](../../../assets/guide/trash.png)

## Restore or delete files

Open **Trash** in the sidebar. Each deleted file shows its **Size** and when it was **Deleted at**. Switch between **List view** and **Folder view** to see the files as a flat list or arranged like the folders they came from.

- **Restore** puts a file back where it was. A restored file is synced to your computer again.
- **Delete permanently** removes a file for good. PrivaSync asks to confirm, because this cannot be undone.
- To work on several files at once, tick them with the checkboxes (or **Select all**) and choose **Restore selection** or **Delete selection permanently**.
- **Empty trash** removes everything in one go.

When you delete a folder, the whole folder moves to the trash, including everything inside.

## Automatic clean-up

Files stay in the trash for **30 days**. After that, PrivaSync removes them automatically. The footer of the trash page reminds you, with a line such as *3 files in the trash · files are removed automatically 30 days after deletion*.

## The trash counts towards your quota

This surprises many people, so remember it: **files in the trash still use your storage**. Your quota covers both your files and your trash.

- The **Storage** indicator in the sidebar and the **Used** value in the trash show the combined amount.
- If you run out of space, uploads are refused until you free some. The fastest way to do that is to **Empty trash** or to delete large files permanently.
- PrivaSync never deletes anything from your trash on its own before the 30 days are over, even when you are out of space. That way, nothing you may still want disappears behind your back.
- Conflict copies also use space until you [resolve them](/priva-sync/guide/conflicts/).

Your quota is set by your administrator. If you need more space, ask them.

## Good to know

- If a person with write access deletes a file in a folder that you shared with them, the file goes into **your** trash, because the folder belongs to you. They cannot see it there. See [Sharing](/priva-sync/guide/sharing/).
- Deleting a whole **sync folder** is different. It removes the folder with all its files, conflicts and shares, and the trash contents for that folder are lost as well. PrivaSync asks you to type the folder name to confirm.
- Removing a sync folder from the desktop client does **not** delete anything on the server.
