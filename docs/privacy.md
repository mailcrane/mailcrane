# Privacy policy

<!-- The privacy page on mailcrane.app is built from this file (website/scripts/build_privacy.py on the website branch). Edit the policy here only. -->

> Mailcrane is not released yet. This policy describes what the app does today. It takes effect, with a date in the table at the end, when the first release is published.

Mailcrane is an email app. It collects nothing: no account with us, no analytics, no crash reports, no ads. The project has no servers of its own, so there is nowhere for your data to go.

## Where your data goes

Your mail, contacts, settings, passwords and sign-in tokens stay on your phone. The app sends them only to the mail servers you add (IMAP, SMTP, JMAP and ManageSieve, always over TLS), so it can fetch, send and organise your mail. Your mail provider's own privacy policy covers what they do with it.

Photos you attach (JPEG, PNG and WebP) are sent without the details a camera or phone writes into them: the location where the photo was taken, the camera's make and model, the owner's name, the date and other notes, and any small preview or video hidden in the file. The photo itself, its colours and which way up it shows are kept. This happens on your phone before the message is sent, signed or encrypted, for forwarded photos too. The file on your phone and your saved draft keep everything; a message you take back with Undo or Edit after tapping Send comes back with the photo as it was sent, without them. HEIC, HEIF and AVIF photos lose the same details, but keep the smaller copy of the picture and any burst or video frames stored with them. A photo the app can't read safely is sent as it is.

Passwords and sign-in tokens are kept in an encrypted file on your phone, encrypted with a key kept in Android Keystore. The key can't be copied off the phone. They are never put in the app's database or logs, and they're left out of backups and transfers to a new phone.

On Android 12 and newer, moving to a new phone with Android's transfer tool copies your mail and settings, but not passwords or sign-in tokens, so you sign in again. On older Android versions the transfer tool copies nothing from Mailcrane.

## Every other connection, and when it happens

- **Account setup.** To find your server settings, the app asks your provider's servers (those named by your email domain or its mail records) for their settings file, and uses your phone's normal DNS to look up your domain's mail records. It also checks a list of known providers that is built into the app (from Mozilla's ISPDB), so your domain is never sent to Mozilla or anyone else.
- **Remote images.** Images stored on the sender's servers load only when you tap "Show images" for that message, **or for senders you've chosen to trust**: one address, or one exact domain, in one account, and only when your provider confirmed the sender is genuine (DKIM or DMARC passed). To trust one, choose "Always show images" from the ⋮ menu next to "Show images". You can remove a trusted sender at any time under Settings → the account → Pictures from senders you trust, or under Settings → Privacy & security, which shows every account's list. Images load without cookies or a referrer, and known tracking pixels are always removed. Loading them tells the sender's server that the message was opened ([ADR 0012](decisions/0012-trusted-image-senders.md)).
- **No link or image checks.** The app's message viewer never contacts Google, or anyone else, to check the links and images in a message: Android's Safe Browsing is turned off in it. A link you tap opens in your browser, which may check it with its own Safe Browsing.
- **Unsubscribe.** If you confirm a one-tap unsubscribe, the app contacts the sender's server to remove you from the list. Another option is an unsubscribe email: Mailcrane shows you the address it goes to, the account it's sent from and its subject, and sends it from your account only when you tap **Send** (or you can edit it first). Otherwise, the sender's web page opens.
- **Links.** Tapping a link in a message opens it in your browser, after showing where it goes (unless you turn that off).
- **About Mailcrane.** In Settings, the links to this website, this policy, the source code and the licence open in your browser, only when you tap one.
- **Signing in with Google.** Choosing "Sign in with Google" for a Gmail account opens Google's sign-in page in your browser, and Google's privacy policy applies. The app then gets and renews its sign-in tokens from Google's sign-in servers, and talks to Gmail's mail servers like any other provider. Sign in with Google is built and is waiting for Google to verify the app; Gmail also works with an app password. Signing in with Microsoft isn't built yet, and this policy will name it before it is.
- **Push wake-ups** (optional, off unless you turn them on). Mailcrane registers with the UnifiedPush distributor app you chose, and that distributor's push server can then wake the app to check your mail. No mail content, address or password goes through it: a wake-up only makes Mailcrane check your own mail servers. Who runs the push server depends on the distributor you pick, and their policy applies. For JMAP accounts, Mailcrane also gives your JMAP mail server the push address and the keys to encrypt what it sends there, so the server can wake the app itself when mail arrives.
- **Downloads and updates** through Google Play, F-Droid or GitHub are covered by those services' own policies.

Nothing else. If a future version adds a connection, this policy will name it before that version is released.

## Permissions

- **Internet and network state:** to reach your mail servers, and to wait for a connection instead of failing.
- **Notifications** (you can refuse): to tell you about new mail.
- **Run in the background and after a restart:** to check for new mail. If you turn on "always on" notifications, the app keeps a connection open to your mail server and shows a permanent notification while it does.
- **Contacts** (optional, asked only when you choose to): to suggest addresses while you write. If you also turn on "Use photos from your contacts", it shows a sender's contact photo in place of their initials. Contacts and photos are read on the phone only. They are never stored by the app, uploaded or sent anywhere, and the app works fully without this permission.

## Your choices

You can remove an account in the app, which deletes its mail and passwords from the phone. Uninstalling Mailcrane deletes everything it stored. Since we hold no data about you, there's nothing for us to hand over, correct or delete.

## Contact and changes

Questions: ask the maintainers in [GitHub Discussions](https://github.com/mailcrane/mailcrane/discussions). Don't post account details there, and report security problems [privately](https://github.com/mailcrane/mailcrane/security/advisories/new).

Changes to this policy are listed below and in the repository history at <https://github.com/mailcrane/mailcrane/commits/main/docs/privacy.md>.

The project's own rule for which connections the app may make, beyond your mail servers, is [decision 0006](https://github.com/mailcrane/mailcrane/blob/main/docs/decisions/0006-network-calls-beyond-the-mail-server.md). A new kind of connection needs a new decision and a change to this policy first.

| Date | Change |
|---|---|
| *[effective date]* | First version |
