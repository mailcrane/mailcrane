+++
title = "Settings"
description = "Where each setting is: search, accounts, the groups, and each account's own page."
template = "page.html"
weight = 5
+++

Open **Settings** from the menu. At the top is a search icon. Below it are your accounts, then the groups of settings, then **About Mailcrane**.

## Find a setting

Tap the search icon and type what you're looking for, such as "dark", "battery" or "signature". Tap a result to go to that setting. Search only shows settings you can change right now. For example, **Lock after** appears only when App lock is on.

## Accounts

Each account has a row with its name. Tap it to open that account's page. **Add account** is below the list.

With five or more accounts, the list becomes a single **Accounts** row that shows how many you have. Open it to see them all and to add another.

## The groups

Each group's row shows its current value, so you can check a setting without opening it.

**General**
- **Conversations: Group by conversation:** show replies together with the message they answer.
- **Reading: Mark as read:** when a message you open counts as read: when it opens, or after a few seconds.
- **Reading: After deleting or moving:** what opens next.
- **Reading: Open the app on:** an account's inbox, or the one you used last.
- **Writing: Undo send:** how long you have to cancel a message after you tap Send.
- **Swipe actions: Swipe right** and **Swipe left:** what a swipe on a message does, such as archive, delete or mark as read. A sample message above them shows the action.

**Notifications**
- **New mail notifications:** tell you about new messages in your inboxes.
- **Always-on sync:** notify you within a minute of new mail by keeping a connection open. It uses more battery and shows a permanent notification. When it's off, Mailcrane checks about every 15 minutes.
- **Sound and vibration for each account:** one row per account. Tap it to open that account's notifications in your phone's settings.

**Appearance**
- **Theme:** Light, Dark, or Follow the system.
- **Use wallpaper colours:** take the app's colours from your wallpaper (Android 12 and later).
- **Dark message bodies:** in dark mode, darken HTML mail instead of showing it on a light page (Android 13 and later).
- **Mailbox density:** how much space each message takes in the list: **Comfortable** shows sender pictures, subject and a preview line, and **Compact** has no pictures and tighter rows.
- **Use photos from your contacts:** show a sender's contact photo in place of their initials. Photos are read on your phone only and never sent anywhere.

**Privacy and security**
- **Links: Remove tracking from links:** strip tracking parameters such as `utm_source` from links before opening them.
- **Links: Confirm links before opening:** show where a link goes before it opens. Links with a warning are always confirmed.
- **Privacy: Pictures from senders you trust:** the senders whose pictures load without asking, for every account. Each account keeps its own list. Remove a sender here at any time.
- **Privacy: Hide message content outside the app:** widgets show only how many messages are unread, not who sent them or their subjects.
- **App lock:** unlock Mailcrane with your fingerprint, face or screen lock. When it's on, you also get **Lock after** and **Allow screenshots**.

**Advanced**
- **Download messages in the background:** recent messages in your inbox are downloaded after each check, so they open at once, even offline. Never on Battery Saver or when storage is low. Pictures from the web are not downloaded.
- **Push wake-ups:** opens a screen with the **Push wake-ups (UnifiedPush)** switch. It lets a UnifiedPush distributor app wake Mailcrane to check for mail, without a permanent connection. See [push notifications](https://github.com/mailcrane/mailcrane/blob/main/docs/unifiedpush.md) for what your server needs.
- **S/MIME certificates** and **OpenPGP keys:** only in the nightly test build, where encryption is switched on. See [encrypted mail](@/docs/guide/encryption.md).

**About Mailcrane** shows the version, the commit it was built from, and links to this website, the privacy policy and the source code. Include the version when you [report a problem](@/alpha.md).

## An account's page

Tap an account under Accounts. The top bar shows its name and address. Below that, a status line shows how the account connects and whether it's signed in, for example "IMAP · Signed in". If the account needs you to sign in again, the line says **Sign in again**, in red.

- **Sign-in:** how the account signs in. A Google account says "Signs in with Google". If that sign-in has expired, the row shows the **Sign in again** card. A password account says "Signs in with a password", and **Update password** changes the password Mailcrane uses: type the new one and tap **Save**. Mailcrane checks it with your mail server before keeping it, and keeps the old one if the server refuses it.
- **Your name:** the name shown to people you write to, with this account's address.
- **Signature:** the text added to the end of messages from this account.
- **Notifications:** opens this account's notifications in your phone's settings, for its sound, vibration and how they show.
- **Save sent messages to the Sent folder:** whether a copy of each message you send is saved on the server.
- **Read receipts:** **Ask** (when a sender asks for one, the message offers Send and Don't send) or **Never**. Opening a message never sends one.
- **Account colour:** the colour of the dot that marks this account's messages in the list.
- **Rules:** how many rules apply to this account, counting the ones for every account. Tap it to see and change them.
- **Server settings:** the servers the account connects to: incoming and outgoing server, port, security and username. For an IMAP account with a password, tap **Change server settings**, make your changes and tap **Check and save**: Mailcrane checks them with your servers first, and the old ones stay if the check fails. A Google account's servers and a JMAP account's server are set for you and can't be changed here. Your password is never shown.
- **Pictures from senders you trust:** this account's trusted senders, each of which you can remove.
- **Prefer encryption** and **Require screen lock to decrypt:** only in the nightly test build, for OpenPGP. See [encrypted mail](@/docs/guide/encryption.md).
- **Advanced:** **My provider's authentication server name.** Set it only if your provider's security checks never show a "Verified" chip on your mail. Leave it empty if you're not sure.
- **Remove account:** removes the account after you confirm. Its mail, drafts and password are deleted from this phone. Nothing is deleted on the mail server.
