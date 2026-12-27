# Testing the Mailcrane alpha

Thank you for trying Mailcrane early. This page is for alpha testers: how to install it, how to add your account, what works, what doesn't yet, and how to tell us what goes wrong.

## What the alpha is

Mailcrane isn't finished. The alpha is a pre-release build for a small group of testers, so expect rough edges:

- Things will break, sometimes badly. Keep using your usual email app alongside it.
- An update may need to sync your mail again from the server. Nothing is lost on the server: Mailcrane only keeps a copy on your phone.
- Features come and go between builds, and some screens are plain or unfinished.

Every bug you report helps. You don't need to be technical to report one.

## Installing and updating

Get the latest **nightly test build** from the [Download page](https://mailcrane.app/download/). It's an APK file, installed directly rather than through an app store.

1. Download the APK on your Android phone (Android 8.0 or newer).
2. Open it. If Android asks, allow your browser or file manager to install apps.
3. Open Mailcrane and add your account.

To **update**, download the newer nightly build and install it the same way. It replaces the old one and keeps your accounts. Test builds are signed with a development key, so they update earlier test builds, but not a version from an app store. When there's an alpha track in an app store, this page will say how to switch.

## Adding your account

Tap **Add account**: on the welcome screen the first time, and later in **Settings**, under your accounts.

1. Type your **email address**.
   - A Gmail address needs no password here: the field is replaced by **Sign in with Google**. See [Gmail](#gmail) below.
2. Otherwise, type your **password** and tap **Continue**. Mailcrane shows "Looking up settings…" while it finds your provider's servers.
3. On **Check these settings**, Mailcrane shows the servers it found and where it found them, for example "From the provider list built into Mailcrane (Mozilla's ISPDB)".
   - If your provider offers both kinds of account, you get two choices: **Use JMAP (recommended)** and **Use IMAP and SMTP**. Keep JMAP unless you have a reason not to.
   - If your mail is handled by Google Workspace (Gmail on your own domain), setup says so and offers **Sign in with Google**, or **Use an app password instead**.
4. Tap **Use these settings**. Mailcrane signs in to your servers ("Checking…") and adds the account. If the server refuses the password, setup says why and asks for it again on the same screen.

To change what was found, tap **Edit settings**. If nothing was found, or you'd rather type everything yourself, tap **Set up manually**: pick **IMAP** or **JMAP**, then enter the server names, ports, security (**SSL/TLS** or **STARTTLS**), username and password, and tap **Sign in**. Mailcrane always uses a secure connection: a server that offers neither is refused, and your password isn't sent to it.

## Gmail

Gmail accounts use **Sign in with Google**. Your password goes to Google in your browser, and Mailcrane never sees it. During the alpha it works a little differently from a finished app:

- **You must be added as a test user first.** Google lets an app that isn't verified yet sign in only the accounts its developer has listed. Email the Gmail address you'll test with to [alpha@mailcrane.app](mailto:alpha@mailcrane.app) (it reaches the maintainer), never in a public issue, and wait until they confirm.
- **Google shows a warning the first time.** You'll see **"Google hasn't verified this app"**. That's expected: Google's review of Mailcrane isn't finished yet. Tap **Advanced**, then **Go to Mailcrane (unsafe)**, and then allow the access it asks for.
- **What Mailcrane can access:** your Gmail mailbox (Google's "read, compose, send and permanently delete" mail permission, the one every IMAP email app needs). Mailcrane uses it to sync, send and move your mail, and talks only to Gmail's own servers. Nothing else in your Google account is touched.

### Sign in again

While the app is unverified, Google ends its sign-ins after **7 days**, and Gmail stops syncing. Mailcrane then shows a banner above your messages: "The sign-in for *your address* has expired, so mail isn't syncing." The account list in Settings also shows "Sign in again" under the address.

Tap **Sign in again** and choose the **same Google account** in your browser. Mailcrane checks the new sign-in and the banner goes. Your account, its settings and the mail on your phone stay as they are.

If only sending stopped working, the banner says "Mailcrane can't send from *your address* until you sign in again. New mail still arrives." **Sign in again** fixes that too.

## Other email providers

Accounts that use IMAP and SMTP with a password work: your own mail server, Fastmail, iCloud, Yahoo and many more.

Many providers want an **app password** rather than your normal one when two-step sign-in is on: iCloud, Yahoo and Fastmail do. Make one in your provider's account settings and use it in Mailcrane. If setup says "This provider won't take this password from Mailcrane", that's what it needs: create an app password, or sign in to your account once in a web browser, then try again.

**Fastmail over JMAP:** Fastmail's JMAP takes an **API token**, not a password. In Fastmail, go to **Settings → Privacy & Security**, then **Manage API tokens** under Connected apps & API tokens, make a token with access to mail (and to sending, if you want to send from Mailcrane), and copy it. In Mailcrane's setup, enter your Fastmail address and keep **Use JMAP (recommended)** (or pick **JMAP** when you set up manually). Paste the token into **Password or API token**. If setup says "This server wants an API token, not a password", that's the field to paste it into.

### When your password stops working

If you change your password, or revoke an app password, Mailcrane shows a banner above your messages: "The mail server stopped accepting the password for *your address*, so mail isn't syncing." Tap **Update password**, type the new password (or a new API token for Fastmail JMAP) and tap **Save**. Mailcrane checks it with your mail server first. If the server accepts it, the banner goes and your mail syncs again. If it refuses it, you'll see why, and the old password stays. If only sending stopped working, the banner says "Mailcrane can't send from *your address* until you update its password. New mail still arrives."

You can change the password at any time: **Settings → your account → Update password**.

### Changing server settings

For an IMAP account with a password, you can change the server names, ports, security and username after setup: **Settings → your account → Server settings → Change server settings**. Make your changes and tap **Check and save**. Mailcrane checks the new settings with your servers before it saves them, and the old ones stay if the check fails.

- If you change a server name, type the password again. Mailcrane sends it only to a server you've confirmed.
- If you change the incoming server, Mailcrane asks first: the mail on your phone is downloaded again from the new server, and changes not yet sent to the old server are dropped.

Gmail's servers are set by Google, and a JMAP account's server comes from its address, so neither can be changed here. To move one of those, remove the account and add it again.

## What works

- IMAP and SMTP accounts, JMAP accounts (such as Fastmail) and Gmail, with settings found for you.
- Several accounts at once, each with its own colour, name and signature.
- Conversations show their messages one under the other. The newest message and every unread one are open. The others are one-line rows: tap a row to open it, tap its header to close it. A run of four or more older rows folds into "N earlier messages"; tap that to show them.
- Reading mail. HTML messages are cleaned before they're shown and never run scripts. Pictures from the internet load only when you ask, or always for senders you trust. Quoted reply text is folded away.
- Writing, replying and forwarding, with attachments, drafts, Undo send and an Outbox for mail that's waiting to go. Compose can also pick a priority, and a JMAP account can send from any of its identities.
- Sharing text or files to Mailcrane from another app, and opening `mailto:` links in it. Compose opens filled in for you to check and send.
- Checks before you send: recipients outside your organisation are tinted (sending is never blocked), a Reply all to 10 people or more asks first, and a message that mentions an attachment but has none asks "Forgot the attachment?". Each account's **Recipient checks** page sets this up.
- Photos you attach (JPEG, PNG, WebP, HEIC, HEIF and AVIF) are sent without their location, camera and owner details.
- Archive, delete and move, with Undo; snooze; colour flags; rules.
- Search, including attachment file names, older mail that was never downloaded, and the servers. From All inboxes, **Search the servers** asks every account. Search says how many older messages have no search text on the phone.
- Notifications for new mail, with Archive and Mark read on the notification. There's also an Always-on sync setting, and push wake-ups through a UnifiedPush app.
- Share and Print a message, a home-screen widget, and an app lock.
- Calendar invites: a message with an invitation shows a card with the event, and you can reply Accept, Maybe or Decline, or add it to your calendar.
- Read receipts: when a sender asks for one, a card appears, and nothing is sent unless you tap **Send receipt**. You can also ask for one when you write a message.

## Known gaps

These are known and tracked. You don't need to report them, but tell us on the issue if one gets in your way.

- **Microsoft accounts** (Outlook.com, Hotmail, Microsoft 365) can't sign in yet ([#45](https://github.com/mailcrane/mailcrane/issues/45)).
- **iCloud, Yahoo and AOL** work with an app password you make yourself; guided setup for them isn't built yet ([#47](https://github.com/mailcrane/mailcrane/issues/47)).
- **Notifications when the app is closed** haven't been tested for battery use and missed mail on real phones yet ([#53](https://github.com/mailcrane/mailcrane/issues/53)).
- **Search** doesn't find mail that's still waiting in the Outbox ([#1302](https://github.com/mailcrane/mailcrane/issues/1302)).
- **Screen readers and very large text** have gaps. The full accessibility pass comes after the alpha ([#68](https://github.com/mailcrane/mailcrane/issues/68)).
- **OpenPGP and S/MIME** encryption are built but unfinished. Their screens (**Settings → Advanced → OpenPGP keys** and **S/MIME certificates**) and the **Encrypt** and **Sign** switches in compose are on in the nightly test build only ([#529](https://github.com/mailcrane/mailcrane/issues/529)). Don't depend on them for anything you can't afford to get wrong.
- **Rare edge cases**: folders renamed or deleted on another device, look-alike folder names, colour flags across devices, and deliberately hostile servers. They're fixed in alpha updates.
- **Importing and blocking** have no screens yet. The app can't import mbox or `.eml` files, or block a sender, until their screens land ([#3027](https://github.com/mailcrane/mailcrane/issues/3027)).
- **Coming in the first alpha updates:** templates and canned replies ([#253](https://github.com/mailcrane/mailcrane/issues/253)), settings backup to an encrypted file ([#254](https://github.com/mailcrane/mailcrane/issues/254)) and an attachments browser ([#261](https://github.com/mailcrane/mailcrane/issues/261)).

## Reporting a bug

1. Open an [alpha bug report](https://github.com/mailcrane/mailcrane/issues/new?template=alpha-bug.yml) on GitHub (you'll need a free GitHub account).
2. Add the version: in Mailcrane, open **Settings → About Mailcrane** and copy the line that starts with "Version".
3. Write the steps that lead to the bug, one per line, so someone else can try the same.
4. Say what happened, and what you expected instead.
5. Add your phone's model and Android version, and your email provider by name only, such as "Gmail" or "Fastmail".
6. A screenshot helps, as long as it shows no real mail.

**Never paste a password, a real email address or the content of a real message** into a bug report, a screenshot or a log: issues on GitHub are public. Write `someone@example.com` or `[removed]` instead. If the bug only shows with one particular message, describe it (for example "an HTML newsletter with a big table") instead of attaching it. If you can, send a made-up test message from another account of your own that shows the same problem, and screenshot that.

For a security problem, don't open a public issue: use GitHub's private reporting, as [SECURITY.md](../SECURITY.md) explains.

## Your privacy

Mailcrane connects to your email provider's servers and nothing else, apart from the few cases the [privacy policy](privacy.md) lists, such as Google's sign-in page for Gmail. It has no analytics, no ads and no crash reporting that phones home. Your mail and passwords stay on your phone and on your provider's servers.
