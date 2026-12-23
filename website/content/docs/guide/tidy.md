+++
title = "Keeping mail tidy"
description = "Archive, delete, snooze, swipe actions, rules, unsubscribe and undo."
template = "page.html"
weight = 4
+++

## Archive and delete

Open a message and use the buttons at the top or its menu: **Archive**, **Delete**, **Mark as unread**, **Flag** or **Move to…**. You can do the same to many messages at once by touching and holding one in the list and selecting more.

After each change a bar says what happened, with **Undo**. See [Undo](@/docs/undo.md) for when it works. A message already in Trash is deleted for good when you delete it again, and Mailcrane asks you to confirm that first. If an account has no Archive folder, Mailcrane says so.

## Swipe actions

Swipe a message in the list to the left or the right. By default, swiping right marks it read or unread and swiping left archives it. You choose what each direction does in **Settings** → **General**, under **Swipe right** and **Swipe left**. The choices are **Archive**, **Delete**, **Mark read or unread**, **Flag or unflag**, **Move to…** or **Nothing**. The settings screen has a sample message to try them on.

<figure class="guide-shot"><img src="../../../screens/qa/swipe-settings-light.webp" alt="The Swipe actions setting: a sample message to swipe, with the choices for Swipe right and Swipe left below." width="540" height="1200" loading="lazy" decoding="async"></figure>

## Snooze

To deal with a message later, open it and tap **Snooze**. Pick **Later today**, **Tomorrow**, **This weekend**, **Next week** or **Pick date and time**. The message leaves your inbox and comes back unread at that time, with a notification. To bring it back sooner, tap **Unsnooze**.

If your mail server can't store the wake-up time, Mailcrane says so: only this phone will bring the message back.

<figure class="guide-shot"><img src="../../../screens/qa/snoozed-light.webp" alt="An open message with a banner that says Snoozed until Fri 27 Nov, 1:00 PM, and an Unsnooze button." width="540" height="1200" loading="lazy" decoding="async"></figure>

## Rules

Rules sort mail for you. Open **Settings**, then your account, then **Rules**, and tap **Add**. A rule checks the sender, the recipient, the subject, whether there's an attachment, a mailing list, or how old the message is. It can move the message to a folder, archive it, mark it read, flag it or delete it. Rules for every account and rules for one account are both listed. If your provider supports ManageSieve, rules can run on the server, so mail is sorted while your phone is off. A rule the server can't run stays on your phone.

If you delete a folder that a rule moves mail into, Mailcrane turns that rule off and tells you.

<figure class="guide-shot"><img src="../../../screens/qa/rule-editor-light.webp" alt="The New rule screen: a name, a From contains condition, a Move to action and switches for how the rule runs." width="540" height="1200" loading="lazy" decoding="async"></figure>

## Unsubscribe

Newsletters that offer it show an **Unsubscribe** button. Before it does anything, Mailcrane says how it will unsubscribe: by asking the sender's server directly, by preparing an email for you to check and send, or by opening the sender's page in your browser.

## Colour flags

Mark messages with one of five colours and find them again in search. See [Organising mail](@/docs/organise.md).

<figure class="guide-shot"><img src="../../../screens/qa/colour-flags-sheet-light.webp" alt="The Colour flags sheet listing Important, Work, Personal, To do and Later, each with a coloured dot and a checkbox." width="540" height="1200" loading="lazy" decoding="async"></figure>
