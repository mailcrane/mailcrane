package app.mailcrane.settings

import androidx.annotation.StringRes
import app.mailcrane.R
import java.text.Normalizer

/**
 * The screens settings live on in the redesigned Settings (#772): the top level, its groups, and each account's
 * page. Parts 2 and 3 navigate by these ids.
 */
enum class SettingsScreenId(
    /** The screen's name in a breadcrumb. */
    @StringRes val title: Int,
) {
    Top(R.string.settings_title),
    InboxAndReading(R.string.settings_screen_inbox_reading),
    Writing(R.string.settings_screen_writing),
    SwipeActions(R.string.settings_screen_swipe_actions),
    Notifications(R.string.settings_notifications_header),
    Appearance(R.string.settings_appearance_header),
    PrivacyAndSecurity(R.string.settings_screen_privacy_security),
    Encryption(R.string.settings_screen_encryption),
    Advanced(R.string.settings_advanced_header),
    About(R.string.about_title),

    /** One account's page; a breadcrumb names the account instead. */
    Account(R.string.settings_screen_account),
}

/** Whether a setting applies to the whole app or to each account separately. */
enum class SettingScope { App, Account }

/** One setting, as search finds it (#772 part 1). */
data class SettingEntry(
    /** Its storage key (the DataStore key for an app setting), stable across releases. */
    val key: String,
    @StringRes val title: Int,
    @StringRes val summary: Int? = null,
    /** Other words people search for it by. */
    val synonyms: List<Int> = emptyList(),
    val screen: SettingsScreenId,
    val scope: SettingScope = SettingScope.App,
)

/**
 * Every setting the user can change, app-wide and per account (#772's inventory). [SettingsRegistryTest] fails
 * when a stored setting is missing from it.
 */
val settingsRegistry: List<SettingEntry> =
    listOf(
        // Inbox and reading.
        SettingEntry(
            "group_by_conversation",
            R.string.settings_group_threads,
            R.string.settings_group_threads_summary,
            listOf(R.string.search_syn_threads),
            SettingsScreenId.InboxAndReading,
        ),
        SettingEntry(
            "mark_read_mode",
            R.string.settings_mark_read,
            synonyms = listOf(R.string.search_syn_unread),
            screen = SettingsScreenId.InboxAndReading,
        ),
        SettingEntry(
            "after_move_action",
            R.string.settings_after_move,
            synonyms = listOf(R.string.search_syn_next_message),
            screen = SettingsScreenId.InboxAndReading,
        ),
        SettingEntry(
            "start_view",
            R.string.settings_start_view,
            synonyms = listOf(R.string.search_syn_open_app),
            screen = SettingsScreenId.InboxAndReading,
        ),
        // Writing.
        SettingEntry(
            "undo_send_seconds",
            R.string.settings_undo_send_header,
            synonyms = listOf(R.string.search_syn_delay),
            screen = SettingsScreenId.Writing,
        ),
        // Swipe actions.
        SettingEntry(
            "swipe_right",
            R.string.settings_swipe_right,
            synonyms = listOf(R.string.search_syn_gesture),
            screen = SettingsScreenId.SwipeActions,
        ),
        SettingEntry(
            "swipe_left",
            R.string.settings_swipe_left,
            synonyms = listOf(R.string.search_syn_gesture),
            screen = SettingsScreenId.SwipeActions,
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
            listOf(R.string.search_syn_battery, R.string.search_syn_push),
            SettingsScreenId.Notifications,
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
            listOf(R.string.search_syn_avatars),
            SettingsScreenId.Appearance,
        ),
        // Privacy and security.
        SettingEntry(
            "clean_links",
            R.string.settings_clean_links,
            R.string.settings_clean_links_summary,
            listOf(R.string.search_syn_tracking),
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
            listOf(R.string.search_syn_pin, R.string.search_syn_fingerprint),
            SettingsScreenId.PrivacyAndSecurity,
        ),
        SettingEntry(
            "app_lock_timeout_seconds",
            R.string.app_lock_after,
            synonyms = listOf(R.string.search_syn_pin),
            screen = SettingsScreenId.PrivacyAndSecurity,
        ),
        SettingEntry(
            "app_lock_allow_screenshots",
            R.string.app_lock_screenshots,
            R.string.app_lock_screenshots_summary,
            screen = SettingsScreenId.PrivacyAndSecurity,
        ),
        // Advanced.
        SettingEntry(
            "background_download",
            R.string.settings_background_download,
            R.string.settings_background_download_summary,
            listOf(R.string.search_syn_wifi, R.string.search_syn_data),
            SettingsScreenId.Advanced,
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

/** Lower case, without accents, so "Thème" and "theme" match. */
internal fun searchKey(text: String): String =
    Normalizer
        .normalize(text, Normalizer.Form.NFD)
        .replace(Regex("\\p{Mn}+"), "")
        .lowercase()
        .trim()

/**
 * The settings matching [query] (title, summary or a synonym; case and accents ignored), each with its
 * breadcrumb. An account setting is listed once per account in [accounts], named after it. A blank query
 * matches nothing.
 */
fun searchSettings(
    query: String,
    accounts: List<SearchAccount>,
    text: (Int) -> String,
    entries: List<SettingEntry> = settingsRegistry,
): List<SettingsSearchResult> {
    val q = searchKey(query)
    if (q.isEmpty()) return emptyList()
    val separator = text(R.string.search_breadcrumb_separator)
    return entries
        .filter { entry ->
            (listOfNotNull(entry.title, entry.summary) + entry.synonyms).any { searchKey(text(it)).contains(q) }
        }.flatMap { entry ->
            val title = text(entry.title)
            when (entry.scope) {
                SettingScope.App ->
                    listOf(SettingsSearchResult(entry, title, "${text(entry.screen.title)}$separator$title"))
                SettingScope.Account ->
                    accounts.map { SettingsSearchResult(entry, title, "${it.name}$separator$title", it.id) }
            }
        }
}
