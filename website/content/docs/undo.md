+++
title = "Undo"
description = "Putting back a message you archived, deleted or moved, and stopping a message you've just sent."
template = "page.html"
weight = 4
+++

Most changes to your mail can be undone for a short while.

## Archive, delete and move

After you archive, delete or move messages, a bar at the bottom of the list says what happened, for example **Archived** or **Deleted**, with an **Undo** button. Tap **Undo** to put the messages back where they were.

The bar appears:

- after you swipe a message;
- after you act on several selected messages at once;
- when you go back to the list from a conversation you changed;
- when you go back to the list after archiving or deleting a message you had open.

Undo works until the change reaches your mail server. If you tap it too late, Mailcrane says "Too late to undo: the change already reached the server". When you undo a change to several messages and only some had reached the server, it says "Some messages had already reached the server and weren't put back."

## Undo send

When you send a message, Mailcrane waits a few seconds before it sends it. While it shows **Sending…**, tap **Undo** to stop it: the message opens again as a draft, with its attachments and formatting, so you can change it or send it later. If it says **Already sent**, it was too late.

If you send a second message while the first one's bar is still showing, the bar switches to the second: the first goes ahead, and **Undo** now stops the second. If you undo the second while the first is already open again for editing, the second is saved in Drafts, and Mailcrane says "Unsent message kept in Drafts".

To choose how long it waits, open **Settings** → **Writing** → **Undo send**: **Off**, or 5, 10, 20 or 30 seconds. It's 10 seconds unless you change it.
