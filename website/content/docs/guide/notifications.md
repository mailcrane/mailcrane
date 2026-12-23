+++
title = "Notifications"
description = "How new-mail alerts work, how to get them sooner, and how to hide what they show."
template = "page.html"
weight = 5
+++

## New-mail notifications

Mailcrane shows one notification for each new message in your inboxes. Each has **Archive** and **Mark read** buttons, so you can deal with a message without opening the app. Turn them on or off in **Settings** → **Notifications** → **New mail notifications**. If Android has notifications turned off for Mailcrane, the setting says so: change it in your phone's settings.

Each account has its own sound and vibration. Open **Settings**, then your account, then **Notifications** to change them in Android's own settings.

## Getting mail sooner

By default, Mailcrane checks for mail about every 15 minutes. You have two ways to get it faster:

- **Always-on sync**, under **Settings** → **Notifications**, keeps a connection open, so new mail arrives within a minute. It uses more battery and shows a permanent notification.
- **Push wake-ups (UnifiedPush)**, under **Settings** → **Advanced**, lets a UnifiedPush app on your phone wake Mailcrane when mail arrives, with no permanent connection and no Google services. It needs a UnifiedPush distributor app on the phone, and your mail server must support it: see [push notifications](https://github.com/mailcrane/mailcrane/blob/main/docs/unifiedpush.md). The alpha hasn't tested push for battery use and missed mail on real phones yet, so treat it as experimental.

If mail still arrives late, Android may be saving battery for Mailcrane: see [Troubleshooting](@/docs/troubleshooting.md).

<figure class="guide-shot"><img src="../../../screens/qa/notification-settings-light.webp" alt="The Notifications settings: switches for New mail notifications and Always-on sync, a battery warning, and Sound and vibration for each account." width="540" height="1200" loading="lazy" decoding="async"></figure>

<figure class="guide-shot"><img src="../../../screens/qa/push-settings-light.webp" alt="The Push wake-ups screen with a Push wake-ups (UnifiedPush) switch that needs a UnifiedPush distributor app." width="540" height="1200" loading="lazy" decoding="async"></figure>

## Hide message content

Turn on **Settings** → **Privacy and security** → **Hide message content outside the app** to keep senders and subjects off your lock screen and home screen. Home-screen widgets then show only how many messages are unread. Each notification then says "New message" and your account's address, without the sender or the subject. On Android 11 and older, it also has no **Archive** or **Mark read** buttons. On Android 12 and later the buttons stay, and Android asks you to unlock the phone before they work.

Turning on the [app lock](@/docs/guide/privacy-and-safety.md#app-lock) hides notification content in the same way.

## The home-screen widget

The Mailcrane widget shows your unread count and the latest messages from all your inboxes. Add it from your phone's widget picker.
