+++
title = "Calendar invitations"
description = "Answer an invitation from the message, and add the event to your calendar app."
template = "page.html"
weight = 8
+++

When a message carries an invitation, Mailcrane shows a card for it in the message, under the heading **Invitation**. It shows the event's title, when and where it is, who organises it, and whether it repeats.

## Answer an invitation

Tap **Accept**, **Maybe** or **Decline**. Mailcrane sends your answer to the organiser by email. It goes through the [Outbox](@/docs/guide/writing.md#the-outbox), and you get an **Undo** for a few seconds, as with any sent message. Afterwards the card says "You accepted", "You said maybe" or "You declined".

Mailcrane won't answer when you aren't on the guest list, when there's no organiser, or when you've already answered. It says why. If a message was sent by someone other than the organiser, the card warns you.

## Add it to your calendar

Tap **Add to calendar** to hand the event to your phone's calendar app. It shows for an invitation and for an event that was only shared, not for a cancelled one. If no calendar app on your phone can take it, Mailcrane says so. Mailcrane doesn't have a calendar of its own.

## Other kinds of invitation

Cancelled events are marked "This event was cancelled", with no buttons. Mailcrane also shows another guest's answer to an invitation, a proposed new time, and an event that was only shared (**Event**).

## What's unfinished

Calendar invitations are in the alpha, so some cases may look rough. If one looks wrong, [report it](@/docs/guide/settings-and-help.md#get-help-or-report-a-bug) without the real message, as described there.
