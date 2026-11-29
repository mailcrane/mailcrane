# Mailcrane UX principles

*From the spec seat's research for #771, at the maintainer's request (2026-11-28). Specs for UI work cite the principle numbers; review and QA check them.*

**Sources and limits:** every claim below is quoted from a source read on 2026-11-28 (links inline). The Apple HIG and Material 3 writing pages render with JavaScript and returned only their titles, so they aren't cited; Android's own settings and accessibility guidance (developer.android.com, source.android.com) stands in for Material. **Searches didn't surface usable Reddit, Lemmy or Hacker News threads** (only old HN items), so user sentiment comes from the forums that did surface: Mozilla Connect, LWN, GrapheneOS, F-Droid and vendor support threads. A later pass could add Reddit if someone can browse it directly.

Each principle has the rule, why (with sources), a Mailcrane example, and how to check it. Specs cite the principle number; review and QA check it.

### P1. Say what happened in plain words, and what to do next
- **Rule:** errors and notices say what happened, in the user's words, and offer a way forward. No error codes on screen, no blame, no dead ends.
- **Why:** NN/g's heuristics: errors "in plain language (no error codes)," "precisely indicate the problem," and "constructively suggest a solution" ([NN/g, 10 heuristics](https://www.nngroup.com/articles/ten-usability-heuristics/)). "Merely stating the problem is also not enough; offer some potential remedies." Avoid "invalid," "illegal" or "incorrect" ([NN/g, error messages](https://www.nngroup.com/articles/error-message-guidelines/)). Users meet "authentication failed" after a password change elsewhere, with "re-add the account" as the folk fix ([Apple Community](https://discussions.apple.com/thread/253098112?page=1), [Mailbird explainer](https://www.getmailbird.com/what-does-authentication-failed-mean-in-email/)).
- **Mailcrane today:** **bad:** a message moved on the server shows "This folder no longer exists." with no way forward (#748). **Good, coming:** "Sign in to <account> again" with the exact fix (#740/#766).
- **Check:** each error string names the thing (message, folder, account) and has an action (Retry, Sign in, Back) or says nothing is needed. No string contains a raw code or "error occurred".

### P2. Plain English
- **Rule:** short, common words; active voice; one idea per sentence; explain a technical term the first time, or don't use it.
- **Why:** "Plain English is mandatory for all of GOV.UK." Use "buy" not "purchase", the active voice, sentences under 25 words, and "words users actually search for" ([GOV.UK, clear language](https://guidance.publishing.service.gov.uk/writing-to-gov-uk-standards/writing-guidelines/clear-language/)). Use "words, phrases, and concepts familiar to the user, rather than internal jargon" ([NN/g](https://www.nngroup.com/articles/ten-usability-heuristics/)). Android settings: avoid "technical jargon" and generic verbs ("Set, Change, Edit, Modify, Manage, Use, Select, Choose") ([developer.android.com, settings](https://developer.android.com/design/ui/mobile/guides/patterns/settings)).
- **Mailcrane today:** **bad:** "Push wake-ups (UnifiedPush)" and the account "Advanced" page's authserv-id field (`settings_authserv_*`) expose protocol terms on main settings screens. **Good:** the undo and snooze texts.
- **Check:** review reads every new string aloud. Anything with a protocol or library name either goes behind Advanced (P4) or gets a plain label with the term as secondary text.

### P3. Don't make people wait or wonder: show state, fast
- **Rule:** show what's happening and what's true now (syncing, sent, queued, signed out), right away. Never show a guess as if it were the stored value.
- **Why:** "Present feedback to the user as quickly as possible (ideally, immediately)" ([NN/g](https://www.nngroup.com/articles/ten-usability-heuristics/)). The Doherty threshold: productivity soars under "<400ms" ([Laws of UX](https://lawsofux.com/)). Secondary text "reflects the current selection" ([developer.android.com, settings](https://developer.android.com/design/ui/mobile/guides/patterns/settings)).
- **Mailcrane today:** **bad, being fixed:** settings rows and swipes acted on defaults before the stored value was read (#581, #654, #696). **Good:** queued actions show at once, and the outbox shows why mail is waiting.
- **Check:** no UI state starts from a hard-coded default for a user setting (the "not read yet" state, #581's pattern). Every long operation shows progress within 400 ms.

### P4. Show the few things most people need; tuck the rest away (two levels at most)
- **Rule:** the first screen shows the common options. Rare and expert options go behind a clearly named entry ("Advanced", "Server settings"). Never more than two levels of hiding.
- **Why:** "Initially, show users only a few of the most important options." Designs with more than two levels "typically have low usability" ([NN/g, progressive disclosure](https://www.nngroup.com/articles/progressive-disclosure/)). "Settings that are not frequently used should be hidden. Use 'Advanced' only when there are at least 3 items to hide" ([source.android.com, settings guidelines](https://source.android.com/docs/core/settings/settings-guidelines)). "Interfaces should not contain information that is irrelevant or rarely needed" ([NN/g](https://www.nngroup.com/articles/ten-usability-heuristics/)). Users on FairEmail: "rather overwhelming to configure", with a Thunderbird team member suggesting "a basic view with an optional advanced section" ([Mozilla Connect](https://connect.mozilla.org/t5/ideas/bring-all-features-in-fairemail-to-thunderbird-android/idi-p/74208)); "the settings panels are a bit daunting" ([LWN](https://lwn.net/Articles/996469)).
- **Mailcrane today:** **bad:** Settings is one long page with about 14 sections, and debug tools, UnifiedPush internals and app lock sit side by side.
- **Check:** a settings screen has at most about 10–15 items ("Showing more than 10-15 items can be overwhelming", source.android.com). "Advanced" groups at least 3 items. No item is more than two taps below its group.

### P5. Group by what people are trying to do, and say which account it affects
- **Rule:** group settings by task (reading, writing, notifications, privacy), not by implementation. Per-account things live on the account's page, app-wide things on the main page, and a label makes the scope obvious.
- **Why:** an entity screen's settings "must be related to this entity" ([source.android.com](https://source.android.com/docs/core/settings/settings-guidelines)). Proton splits "account settings (which are settings for the account you are using) and app settings, which apply to the entire app" ([Proton](https://proton.me/news/android-multi-account-support)). Gmail's help: General settings "apply to all the Google Accounts"; account settings "only apply to the account you selected" ([Gmail help](https://support.google.com/mail/answer/2819492?hl=en)). BlueMail separates Accounts from Global Settings ([BlueMail help](https://bluemail.me/help/open-settings/)). Avoid vague group titles such as "General settings" ([source.android.com](https://source.android.com/docs/core/settings/settings-guidelines)).
- **Mailcrane today:** **good:** each account has its own page (#492). **Bad:** Rules is per-account but sits on the app-wide page (#500 added "for <account>" as a patch).
- **Check:** every setting is tagged *app* or *account* in the proposal's inventory, and lives on the matching page.

### P6. Work like other good mail apps (Jakob's law), and like Android
- **Rule:** use the patterns people already know: swipe to archive or delete with Undo, settings from the drawer, a back arrow, switches for on/off. Be different only where it's clearly better.
- **Why:** "Follow platform and industry conventions" ([NN/g](https://www.nngroup.com/articles/ten-usability-heuristics/)); users prefer your app to work like the ones they know (Jakob's law, [Laws of UX](https://lawsofux.com/)). Settings go in "secondary navigation locations, such as top bars or menus" ([developer.android.com](https://developer.android.com/design/ui/mobile/guides/patterns/settings)). "Respect system settings" ([same](https://developer.android.com/design/ui/mobile/guides/patterns/settings)).
- **Mailcrane today:** **good:** the dynamic colour and system theme follow Android.
- **Check:** a new interaction cites the convention it follows, or why it departs.

### P7. Let people undo, and protect them from costly mistakes
- **Rule:** reversible actions get Undo for long enough to use it. Irreversible ones (delete for good, remove account, export a secret key) ask first, saying exactly what's lost.
- **Why:** users need "a clearly marked 'emergency exit'"; "present users with a confirmation option" before a commit ([NN/g](https://www.nngroup.com/articles/ten-usability-heuristics/)). "Safeguard against likely mistakes," "Preserve the user's input" ([NN/g, errors](https://www.nngroup.com/articles/error-message-guidelines/)).
- **Mailcrane today:** **good:** the core holds an undoable action (#640). **Bad, being fixed:** an Undo snackbar lost when opening another message (#680), and queued snackbars outliving their window (#656).
- **Check:** every destructive action has Undo or a confirmation naming the loss, and the Undo works for its whole visible window (tests with a clock).

### P8. Everyone can use it: TalkBack, large text, contrast, touch size
- **Rule:** every control has a label that says what it does and to what; text scales to 200 % without breaking; contrast at least 4.5:1 for normal text and 3:1 for icons; touch targets at least 48 dp; colour never carries meaning alone.
- **Why:** "Each label must explain the semantics of a particular element"; expose swipe actions as accessibility actions; use "patterns and position, along with color" ([Android accessibility principles](https://developer.android.com/guide/topics/ui/accessibility/principles)). 4.5:1 for text under 18pt (3:1 otherwise), and "at least 48dpx48dp" targets ([developer.android.com, accessibility](https://developer.android.com/guide/topics/ui/accessibility/apps)); 3:1 for non-text elements ([Android design, accessibility](https://developer.android.com/design/ui/mobile/guides/foundations/accessibility)). "This is for everyone" ([GOV.UK design principles](https://www.gov.uk/guidance/government-design-principles)).
- **Mailcrane today:** **good:** rule switches and reorder buttons named for TalkBack (#593). **Bad, being fixed:** "Remove" breaking mid-word at 1.3× (#728).
- **Check:** QA runs light, dark and font 1.3/2.0 plus TalkBack on every UI PR; Robolectric tests assert content descriptions; the Accessibility Scanner on new screens.

### P9. Fewer choices, better defaults
- **Rule:** every setting must earn its place. Prefer a good default to a new option. When a choice is needed, offer few options.
- **Why:** decision time rises with "the number and complexity of choices" (Hick's law); about "7 (plus or minus 2) items" in working memory (Miller's law) ([Laws of UX](https://lawsofux.com/)). GOV.UK: "Do less", "Do the hard work to make it simple" ([GOV.UK design principles](https://www.gov.uk/guidance/government-design-principles)). FairEmail's own tutorial: "all settings here are optional. FairEmail works without any modifications" ([FairEmail settings overview](https://git.mashibing.com/msb-public/FairEmail/raw/tag/1.2298/tutorials/SETTINGS-OVERVIEW.md)), and yet people still find it daunting (P4's sources).
- **Mailcrane today:** **to review:** density (two choices), "dark message bodies", "contact photos", "hide content outside the app": each needs a reason to be a setting rather than a default.
- **Check:** a spec adding a setting says why a default isn't enough, and which existing setting it could replace.

### P10. Put settings where they're used
- **Rule:** an option people change while doing something lives there (in context), with Settings as the second home if needed.
- **Why:** "Don't include frequently accessed actions. These should be contextual to the feature they most affect" ([developer.android.com, settings](https://developer.android.com/design/ui/mobile/guides/patterns/settings)). "Make settings easy to find," with duplication only through a separate screen ([source.android.com](https://source.android.com/docs/core/settings/settings-guidelines)).
- **Mailcrane today:** **good:** swipe actions chosen by swiping a sample row (#553). **To do:** remote images per sender belong on the message, as an HN user put it: the "popup every time with text and settings is too heavy" ([HN](https://news.ycombinator.com/item?id=4971306)).
- **Check:** the proposal lists each setting's in-context entry point, or says there isn't one.

### P11. Privacy by default, explained plainly
- **Rule:** the private choice is the default (remote images off, no trackers, links cleaned), and the app says what it never does, in plain words with proof.
- **Why:** "This is for everyone"; "make things open" ([GOV.UK](https://www.gov.uk/guidance/government-design-principles)). AGENTS.md §4. People choose apps over trust ([F-Droid forum, GrapheneOS discussions](https://discuss.grapheneos.org/d/7238-material-you-email-client)).
- **Mailcrane today:** **good:** link cleaning on by default, remote images blocked, the website's "never does" list (#709).
- **Check:** a new option touching privacy defaults to private, and its text says what changes for the user.

### P12. Find any setting
- **Rule:** once settings span several screens, Settings has a search that finds every setting by its title and synonyms, and shows where it lives.
- **Why:** "For complex or deep settings hierarchies, add search functionality" ([developer.android.com, settings](https://developer.android.com/design/ui/mobile/guides/patterns/settings)). Results show "the title, subtext (if available), and the breadcrumb location" ([source.android.com](https://source.android.com/docs/core/settings/settings-guidelines)). Fastmail: "you can search for a settings screen by clicking the Search settings bar at the top" ([Fastmail help](https://www.fastmail.help/hc/en-us/articles/6414132167311-Fastmail-settings)).
- **Mailcrane today:** no settings search.
- **Check:** every setting has an entry in the search index (a test that fails if a new setting has no entry).

---

## How specs, review and QA use this
- **Specs:** a "UX principles" line listing the ones that apply (for example "P1, P8"), with how the spec meets them.
- **Review:** checks the strings and screens of UI PRs against the cited principles; a miss is a finding.
- **QA:** P3, P7 and P8 are on every device check (state shown, Undo window, light/dark/large text/TalkBack).
