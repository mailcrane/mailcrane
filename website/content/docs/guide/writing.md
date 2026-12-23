+++
title = "Writing mail"
description = "Compose, reply, forward, attachments, drafts, the Outbox, undo send and scheduled send."
template = "page.html"
weight = 3
+++

## Write a message

Tap **Compose**. Choose who it's from if you have more than one account or address, then fill in **To**, **Subject** and the message. Tap **Cc/Bcc** to add copies. A recipient that isn't a valid address is marked with a warning icon, and Mailcrane asks you to fix or remove it before it sends. Tap **Send** when you're done.

You can format the text with bold, italic, lists and links. Each account has its own signature: set it in **Settings**, then your account, then **Signature**.

<figure class="guide-shot"><img src="../../../screens/qa/compose-light.webp" alt="The New message screen with To, Subject, a formatting toolbar for bold, italic, lists and links, and a Plain text button." width="540" height="1200" loading="lazy" decoding="async"></figure>

## Reply and forward

Open a message and tap **Reply**, **Reply all** or **Forward**. Mailcrane adds the original text as a quote ("On … wrote:"). When you forward, the original attachments are included.

## Attachments

Tap **Attach files** and pick them. Mailcrane tells you if a file is too big, can't be read or is already attached. Files that add up to more than 25 MB get a warning, because many providers refuse messages that large.

## Drafts

Drafts save as you type and are kept in your Drafts folder on the server, so you can carry on from another device. To throw one away, tap **Discard** in the **More** menu and confirm. A draft that couldn't be uploaded yet stays on your phone and is listed as "Only on this device for now".

## The Outbox

If you're offline, or the server can't take the message right now, Mailcrane keeps it in the **Outbox** and sends it when it can. Nothing is lost. Each waiting message shows why it hasn't gone, with **Retry**, **Edit**, **Send now** and **Delete**. A message the server refused, or one that needs you to sign in again, says so.

<figure class="guide-shot"><img src="../../../screens/qa/outbox-light.webp" alt="The Outbox with one message marked Sending and a progress bar." width="540" height="1200" loading="lazy" decoding="async"></figure>

## Undo send

After you tap **Send**, Mailcrane waits a few seconds before it sends. While the bar says **Sending…**, tap **Undo** to get the message back as a draft. Choose the wait, or turn it off, in **Settings** → **General** → **Undo send**. More in [Undo](@/docs/undo.md).

<figure class="guide-shot"><img src="../../../screens/qa/undo-send-light.webp" alt="An open message with a Sending bar at the bottom and an Undo button next to it." width="540" height="1200" loading="lazy" decoding="async"></figure>

## Schedule send

In the compose screen, tap the **More** menu (the three dots) and choose **Schedule send**. Pick **Tomorrow morning**, **Tomorrow afternoon**, **Monday morning**, or a date and time of your own. The message waits in the Outbox, marked "Scheduled for …".

Who sends it depends on your mail server. If the server can send it later itself, it goes on time even with your phone off, and then you can no longer cancel it. If not, your phone sends it, so it may be late when the phone is off or offline.

## Priority and read receipts

The same **More** menu has **Priority** (High, Normal or Low) and **Request read receipt**. When you get a message that asks for a read receipt, Mailcrane asks you first: tap **Send receipt** or **Don't send**. Nothing goes without your answer.
