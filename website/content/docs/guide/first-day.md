+++
title = "Your first day"
description = "Install Mailcrane, add an account, wait for the first sync and find your way around."
template = "page.html"
weight = 1
+++

## Install

Mailcrane needs Android 8.0 or later. It isn't in the app stores yet. Testers install the nightly test build from the [download page](@/download.md): you download an APK file and open it. If Android asks, allow your browser or file manager to install apps. To update, install the newer build the same way: it keeps your accounts. The [alpha page](@/alpha.md) has the details, and says what the test build can't do yet.

A test build isn't for daily use. Keep your usual email app alongside it.

## Add an account

1. Open Mailcrane and tap **Add account**.
2. Type your email address and your password, then tap **Continue**. Mailcrane shows "Looking up settings…" while it finds your provider's servers.
3. Check the settings it found and tap **Use these settings**.

Gmail addresses show **Sign in with Google** instead of a password field. Some providers want an app password rather than your normal one. These steps are covered in [Add an account](@/docs/add-account.md) and the [provider guides](@/docs/providers/_index.md). If something fails, see [Troubleshooting](@/docs/troubleshooting.md).

Mailcrane signs in to your mail servers before it saves the account, and your password stays in Android's secure storage on your phone.

To add another account later, open **Settings** and tap **Add account** under your accounts. You can have several. Each gets its own colour dot in the message list.

## The first sync

Right after you add an account, Mailcrane downloads your recent mail and shows it in the inbox. A big mailbox can take a little while. Pull down on the list to check for new mail by hand. If your phone is offline, you see what's already on it.

If a problem stops the sync, a message above the list says why, for example that the server can't be reached or wants you to sign in again.

## Find your way around

- **The message list** shows your inbox. With more than one account, **All inboxes** shows them together.
- **The folder drawer** lists your folders, such as Inbox, Drafts, Sent, Archive, Spam and Trash. Open it with the folders button at the top left. Tap **Manage folders** to create, rename, move or delete folders.
- **Compose** is the button that starts a new message.
- **Search** is the magnifying glass at the top.
- **Settings** is in the menu. [Settings](@/docs/settings.md) explains each group.

On a tablet or foldable, the list and the open message sit side by side.

Next: [Reading and finding mail](@/docs/guide/reading-and-finding.md).

<figure class="guide-shot"><img src="../../../screens/qa/folders-drawer-light.webp" alt="The side menu in light theme: Inbox with its unread count, Drafts, Sent, Archive, Spam, Trash and Manage folders." width="540" height="1200" loading="lazy" decoding="async"></figure>

<figure class="guide-shot"><img src="../../../screens/qa/all-inboxes-light.webp" alt="All inboxes in light theme: conversations from two accounts in one list, each sender with a coloured initial." width="540" height="1200" loading="lazy" decoding="async"></figure>
