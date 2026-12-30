package app.mailcrane.settings

import androidx.annotation.StringRes
import androidx.compose.runtime.saveable.Saver
import app.mailcrane.R
import app.mailcrane.security.CryptoUi
import java.text.Normalizer

/**
 * The screens settings live on in the redesigned Settings (#772): the top level, its groups, the screens a group
 * opens, and each account's page. Parts 2 and 3 navigate by these ids; the screen shown is saved by its name
 * ([settingsScreenIdSaver]).
 */
enum class SettingsScreenId(
    /** The screen's name in a breadcrumb. */
    @StringRes val title: Int,
) {
    Top(R.string.settings_title),
    General(R.string.settings_screen_general),
    Notifications(R.string.settings_notifications_header),
    Appearance(R.string.settings_appearance_header),
    PrivacyAndSecurity(R.string.settings_screen_privacy_security),
    Encryption(R.string.settings_screen_encryption),
    Advanced(R.string.settings_advanced_header),

    /** UnifiedPush, opened from Advanced (#1282). */
    PushWakeUps(R.string.settings_screen_push_wake_ups),

    /** Every account's trusted picture senders, opened from Privacy & security (#2024). */
    TrustedImages(R.string.settings_trusted_images_title),

    /** Every account's blocked senders, opened from Privacy & security (#3025). */
    BlockedSenders(R.string.settings_blocked_senders_title),

    /** Own S/MIME certificates, opened from Advanced behind the crypto flag (#669) until an Encryption keys screen. */
    SmimeCertificates(R.string.smime_certificates_title),

    /** Own and contacts' OpenPGP keys, opened from Advanced behind the crypto flag (#529). */
    PgpKeys(R.string.pgp_keys_title),
    About(R.string.about_title),

    /** One account's page; a breadcrumb names the account instead. */
    Account(R.string.settings_screen_account),
    ;

    /**
     * The screen Back returns to, and the first part of a breadcrumb when it isn't the top level: Advanced for Push
     * wake-ups (#1282), Privacy & security for the trusted picture senders (#2024) and the blocked senders (#3025), the top level for
     * every other screen, none for the top level itself.
     */
    val parent: SettingsScreenId?
        get() =
            when (this) {
                Top -> null
                PushWakeUps -> Advanced
                SmimeCertificates -> Advanced
                PgpKeys -> Advanced
                TrustedImages, BlockedSenders -> PrivacyAndSecurity
                else -> Top
            }
}

/** Where Back goes from [screen]: its parent, so Push wake-ups › Advanced › Top (#1282); the top level stays put. */
internal fun settingsBack(screen: SettingsScreenId): SettingsScreenId = screen.parent ?: SettingsScreenId.Top

/**
 * Saves the screen by its name, so a config change restores it, and a name an update removed opens the top level
 * instead of failing (#1282).
 */
val settingsScreenIdSaver: Saver<SettingsScreenId, String> =
    Saver(
        save = { it.name },
        restore = { name -> SettingsScreenId.entries.firstOrNull { it.name == name } ?: SettingsScreenId.Top },
    )

/** Where [screen] lives, as search shows it: "Advanced › Push wake-ups" below a group, else the screen's name. */
fun settingsBreadcrumb(
    screen: SettingsScreenId,
    text: (Int) -> String,
): String {
    val parent = screen.parent
    return if (parent == null || parent == SettingsScreenId.Top) {
        text(screen.title)
    } else {
        text(R.string.settings_breadcrumb).format(text(parent.title), text(screen.title))
    }
}

/** Whether a setting applies to the whole app or to each account separately. */
enum class SettingScope { App, Account }

/** What decides whether Settings shows a setting right now (#816 review). */
data class SettingsShown(
    /** `Build.VERSION.SDK_INT`. */
    val sdk: Int = Int.MAX_VALUE,
    val appLockOn: Boolean = true,
    val notificationsOn: Boolean = true,
    val accountCount: Int = 1,
    /** Whether the crypto screens are on ([CryptoUi.enabled], #669): off, S/MIME's row is neither shown nor found. */
    val cryptoUi: Boolean = CryptoUi.enabled,
)

/** One setting, as search finds it (#772 part 1). */
data class SettingEntry(
    /**
     * A stable id that parts 2 and 3 navigate by. It is the storage key where the setting has one (the DataStore
     * key, or `file.key` for SharedPreferences); `about`, `rules`, `sign_in` and `account_notifications` aren't
     * stored. Don't rename one.
     */
    val key: String,
    @StringRes val title: Int,
    @StringRes val summary: Int? = null,
    /** Other words people search for it by. */
    val synonyms: List<Int> = emptyList(),
    val screen: SettingsScreenId,
    val scope: SettingScope = SettingScope.App,
    /** Whether Settings shows it now: search leaves out what the screen hides. */
    val available: (SettingsShown) -> Boolean = { true },
)

/**
 * Every setting the user can change, app-wide and per account (#772's inventory). [SettingsRegistryTest] fails
 * when a stored setting is missing from it.
 */
val settingsRegistry: List<SettingEntry> =
    listOf(
        // General: conversations and reading.
        SettingEntry(
            "group_by_conversation",
            R.string.settings_group_threads,
            R.string.settings_group_threads_summary,
            listOf(R.string.search_syn_threads),
            SettingsScreenId.General,
        ),
        SettingEntry(
            "mark_read_mode",
            R.string.settings_mark_read,
            synonyms = listOf(R.string.search_syn_unread),
            screen = SettingsScreenId.General,
        ),
        SettingEntry(
            "after_move_action",
            R.string.settings_after_move,
            synonyms = listOf(R.string.search_syn_next_message),
            screen = SettingsScreenId.General,
        ),
        SettingEntry(
            "start_view",
            R.string.settings_start_view,
            synonyms = listOf(R.string.search_syn_open_app),
            screen = SettingsScreenId.General,
            available = { it.accountCount > 0 },
        ),
        // General: writing.
        SettingEntry(
            "undo_send_seconds",
            R.string.settings_undo_send_header,
            synonyms = listOf(R.string.search_syn_delay),
            screen = SettingsScreenId.General,
        ),
        SettingEntry(
            "attachment_reminder",
            R.string.settings_attachment_reminder,
            R.string.settings_attachment_reminder_summary,
            synonyms = listOf(R.string.search_syn_attachment_reminder),
            screen = SettingsScreenId.General,
        ),
        // General: swipe actions.
        SettingEntry(
            "swipe_right",
            R.string.settings_swipe_right,
            synonyms = listOf(R.string.search_syn_gesture),
            screen = SettingsScreenId.General,
        ),
        SettingEntry(
            "swipe_left",
            R.string.settings_swipe_left,
            synonyms = listOf(R.string.search_syn_gesture),
            screen = SettingsScreenId.General,
        ),
        // Notifications.
        SettingEntry(
            "notifications_enabled",
            R.string.settings_notifications,
            R.string.settings_notifications_summary,
            listOf(R.string.search_syn_alerts),
            SettingsScreenId.Notifications,
        ),
        SettingEntry(
            "always_on_sync",
            R.string.settings_always_on,
            R.string.settings_always_on_summary,
            listOf(R.string.search_syn_battery, R.string.search_syn_push, R.string.search_syn_always_on),
            SettingsScreenId.Notifications,
            available = { it.notificationsOn },
        ),
        // Each account's sound and vibration, in the phone's settings, one row per account (#1503).
        SettingEntry(
            "account_notifications",
            R.string.settings_notifications_per_account,
            synonyms = listOf(R.string.search_syn_notification_sound),
            screen = SettingsScreenId.Notifications,
        ),
        SettingEntry(
            "unifiedpush.enabled",
            R.string.push_title,
            R.string.push_summary,
            listOf(R.string.search_syn_push, R.string.search_syn_push_gateway),
            SettingsScreenId.PushWakeUps,
        ),
        // Appearance.
        SettingEntry(
            "theme_mode",
            R.string.settings_theme_label,
            synonyms = listOf(R.string.search_syn_dark, R.string.search_syn_night),
            screen = SettingsScreenId.Appearance,
        ),
        SettingEntry(
            "dynamic_color",
            R.string.settings_dynamic_color,
            R.string.settings_dynamic_color_summary,
            listOf(R.string.search_syn_colours),
            SettingsScreenId.Appearance,
            // Shown from Android 12 (Material You).
            available = { it.sdk >= 31 },
        ),
        SettingEntry(
            "dark_message_bodies",
            R.string.settings_dark_bodies,
            R.string.settings_dark_bodies_summary,
            listOf(R.string.search_syn_dark),
            SettingsScreenId.Appearance,
        ),
        SettingEntry(
            "mailbox_density",
            R.string.settings_density,
            synonyms = listOf(R.string.search_syn_compact),
            screen = SettingsScreenId.Appearance,
        ),
        SettingEntry(
            "contact_photos",
            R.string.settings_contact_photos,
            R.string.settings_contact_photos_summary,
            listOf(R.string.search_syn_avatars, R.string.search_syn_initials),
            SettingsScreenId.Appearance,
        ),
        // Privacy and security.
        SettingEntry(
            "blocked_senders",
            R.string.settings_blocked_senders_title,
            R.string.settings_blocked_senders_summary,
            listOf(R.string.search_syn_block),
            SettingsScreenId.PrivacyAndSecurity,
        ),
        SettingEntry(
            "clean_links",
            R.string.settings_clean_links,
            R.string.settings_clean_links_summary,
            listOf(R.string.search_syn_tracking, R.string.search_syn_utm),
            SettingsScreenId.PrivacyAndSecurity,
        ),
        SettingEntry(
            "confirm_links",
            R.string.settings_confirm_links,
            R.string.settings_confirm_links_summary,
            screen = SettingsScreenId.PrivacyAndSecurity,
        ),
        SettingEntry(
            "hide_content_outside_app",
            R.string.settings_hide_outside,
            R.string.settings_hide_outside_summary,
            screen = SettingsScreenId.PrivacyAndSecurity,
        ),
        SettingEntry(
            "app_lock_enabled",
            R.string.app_lock_title,
            R.string.app_lock_summary,
            listOf(R.string.search_syn_pin, R.string.search_syn_fingerprint, R.string.search_syn_face),
            SettingsScreenId.PrivacyAndSecurity,
        ),
        SettingEntry(
            "app_lock_timeout_seconds",
            R.string.app_lock_after,
            synonyms = listOf(R.string.search_syn_pin),
            screen = SettingsScreenId.PrivacyAndSecurity,
            available = { it.appLockOn },
        ),
        SettingEntry(
            "app_lock_allow_screenshots",
            R.string.app_lock_screenshots,
            R.string.app_lock_screenshots_summary,
            screen = SettingsScreenId.PrivacyAndSecurity,
            available = { it.appLockOn },
        ),
        // Advanced.
        SettingEntry(
            "background_download",
            R.string.settings_background_download,
            R.string.settings_background_download_summary,
            listOf(R.string.search_syn_wifi, R.string.search_syn_data),
            SettingsScreenId.Advanced,
        ),
        SettingEntry(
            "smime_certificates",
            R.string.smime_certificates_title,
            R.string.smime_certificates_row_summary,
            listOf(R.string.smime_search_syn_certificate),
            SettingsScreenId.Advanced,
            available = { it.cryptoUi },
        ),
        SettingEntry(
            "pgp_keys",
            R.string.pgp_keys_title,
            R.string.pgp_keys_row_summary,
            listOf(R.string.pgp_search_syn_keys),
            SettingsScreenId.Advanced,
            available = { it.cryptoUi },
        ),
        // About.
        SettingEntry(
            "about",
            R.string.about_title,
            R.string.about_settings_summary,
            listOf(R.string.search_syn_version, R.string.search_syn_licence),
            SettingsScreenId.About,
        ),
        // Each account's page.
        SettingEntry(
            "display_name",
            R.string.account_page_name_header,
            synonyms = listOf(R.string.search_syn_sender_name),
            screen = SettingsScreenId.Account,
            scope = SettingScope.Account,
        ),
        // Opens the account's Signature page (#1284).
        SettingEntry(
            "signature",
            R.string.settings_signature_header,
            synonyms = listOf(R.string.search_syn_sign_off),
            screen = SettingsScreenId.Account,
            scope = SettingScope.Account,
        ),
        SettingEntry(
            "save_sent",
            R.string.settings_save_sent_header,
            synonyms = listOf(R.string.search_syn_sent),
            screen = SettingsScreenId.Account,
            scope = SettingScope.Account,
        ),
        // Ask or Never for read receipts (#264).
        SettingEntry(
            "read_receipts",
            R.string.settings_read_receipts_header,
            synonyms = listOf(R.string.search_syn_read_receipts),
            screen = SettingsScreenId.Account,
            scope = SettingScope.Account,
        ),
        SettingEntry(
            "account_color",
            R.string.settings_account_color_header,
            synonyms = listOf(R.string.search_syn_colours),
            screen = SettingsScreenId.Account,
            scope = SettingScope.Account,
        ),
        SettingEntry(
            "authserv_id",
            R.string.settings_authserv_field,
            R.string.settings_authserv_explain,
            screen = SettingsScreenId.Account,
            scope = SettingScope.Account,
        ),
        // The account page's OpenPGP switches (#529), shown only behind the crypto flag; stored by the core.
        SettingEntry(
            PGP_PREFER_ENCRYPT_KEY,
            R.string.pgp_prefer_encrypt,
            R.string.pgp_prefer_encrypt_summary,
            listOf(R.string.pgp_search_syn_keys),
            screen = SettingsScreenId.Account,
            scope = SettingScope.Account,
            available = { it.cryptoUi },
        ),
        SettingEntry(
            PGP_SCREEN_LOCK_KEY,
            R.string.pgp_screen_lock,
            R.string.pgp_screen_lock_summary,
            listOf(R.string.pgp_search_syn_keys),
            screen = SettingsScreenId.Account,
            scope = SettingScope.Account,
            available = { it.cryptoUi },
        ),
        // The account page's row to its trusted image senders (#555, their own page since #2024). One key, on the
        // account page: the Privacy & security row opens a view over the same per-account lists.
        SettingEntry(
            TRUSTED_IMAGES_KEY,
            R.string.settings_trusted_images_title,
            R.string.settings_trusted_images_explain,
            listOf(R.string.settings_trusted_images_header),
            screen = SettingsScreenId.Account,
            scope = SettingScope.Account,
        ),
        SettingEntry(
            "rules",
            R.string.settings_rules_header,
            synonyms = listOf(R.string.search_syn_filters),
            screen = SettingsScreenId.Account,
            scope = SettingScope.Account,
        ),
        SettingEntry(
            "sign_in",
            R.string.search_sign_in,
            synonyms = listOf(R.string.search_syn_password, R.string.search_syn_log_in),
            screen = SettingsScreenId.Account,
            scope = SettingScope.Account,
        ),
    )

/**
 * Keys stored in the app's settings that aren't settings the user changes (remembered state and one-off
 * prompts), so the registry leaves them out on purpose.
 */
val internalSettingKeys: Set<String> =
    setOf(
        "recent_searches",
        "contacts_prompt_answered",
        "notification_prompt_answered",
        "debug_account_warning_seen",
        "last_account_id",
        "last_folder_id",
    )

/** One search result: the setting, its title, where it lives, and the account it belongs to (if any). */
data class SettingsSearchResult(
    val entry: SettingEntry,
    val title: String,
    val breadcrumb: String,
    val accountId: Long? = null,
)

/** An account, as search names it. */
data class SearchAccount(
    val id: Long,
    val name: String,
)

/**
 * Lower case, without accents, punctuation turned into spaces and runs of spaces collapsed, so "Thème" matches
 * "theme" and "sign-off" matches "sign off" (#816 review).
 */
internal fun searchKey(text: String): String =
    Normalizer
        .normalize(text, Normalizer.Form.NFD)
        .replace(Regex("\\p{Mn}+"), "")
        .lowercase()
        .replace(Regex("[^\\p{L}\\p{N}]+"), " ")
        .trim()

/**
 * Whether every word of [query] appears in [haystack] (all of an entry's texts), each word either as is or
 * across a hyphen or space ("wifi" finds "Wi-Fi") (#816 review).
 */
private fun matches(
    query: String,
    haystack: String,
): Boolean {
    val words = searchKey(query).split(' ').filter { it.isNotEmpty() }
    if (words.isEmpty()) return false
    val spaced = searchKey(haystack)
    val compact = spaced.replace(" ", "")
    return words.all { spaced.contains(it) || compact.contains(it) }
}

/**
 * The settings matching [query] (every word in its title, summary or synonyms; case, accents and punctuation
 * ignored) that Settings shows now ([shown]), each with where it lives: the screen, or for an account setting
 * the account, listed once per account. A blank query matches nothing.
 */
fun searchSettings(
    query: String,
    accounts: List<SearchAccount>,
    text: (Int) -> String,
    shown: SettingsShown = SettingsShown(),
    entries: List<SettingEntry> = settingsRegistry,
): List<SettingsSearchResult> {
    if (searchKey(query).isEmpty()) return emptyList()
    return entries
        .filter { it.available(shown) }
        .filter { entry ->
            val haystack = (listOfNotNull(entry.title, entry.summary) + entry.synonyms).joinToString(" ") { text(it) }
            matches(query, haystack)
        }.flatMap { entry ->
            val title = text(entry.title)
            when (entry.scope) {
                // The place only, not the setting again (#816 review).
                SettingScope.App -> listOf(SettingsSearchResult(entry, title, settingsBreadcrumb(entry.screen, text)))
                SettingScope.Account -> accounts.map { SettingsSearchResult(entry, title, it.name, it.id) }
            }
        }
}

/**
 * Names for [accounts] in breadcrumbs: the display name, or the address when it has none or another account
 * has the same name (#816 review).
 */
fun searchAccountNames(accounts: List<Triple<Long, String, String>>): List<SearchAccount> {
    val counts = accounts.groupingBy { it.second.trim() }.eachCount()
    return accounts.map { (id, name, email) ->
        val n = name.trim()
        SearchAccount(id, if (n.isEmpty() || (counts[n] ?: 0) > 1) email else n)
    }
}
