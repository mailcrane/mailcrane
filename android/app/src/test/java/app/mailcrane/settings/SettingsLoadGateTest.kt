package app.mailcrane.settings

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteractionCollection
import androidx.compose.ui.test.and
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.notify.MailNotifier
import app.mailcrane.security.AppLock
import app.mailcrane.settings.groups.GroupSections
import app.mailcrane.settings.groups.GroupSettings
import app.mailcrane.settings.groups.SettingsGroupScreen
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #921: until the settings file is read, no settings row shows a default as the user's value (the #581 pattern). No
 * radio is selected, no switch shows, a tap changes nothing, and a group's status line is empty; once read, the
 * stored values show.
 */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class SettingsLoadGateTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private val radios = SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.RadioButton)

    private fun toggles(): SemanticsNodeInteractionCollection = compose.onAllNodes(isToggleable())

    private fun selected(): SemanticsNodeInteractionCollection = compose.onAllNodes(isSelected())

    private fun swipeRows(): SemanticsNodeInteractionCollection =
        compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsActions.CustomActions))

    /** Choice rows a tap opens: none until the setting is read (#1281). */
    private fun openableChoices(): SemanticsNodeInteractionCollection =
        compose.onAllNodes(hasTestTag(CHOICE_ROW_TAG) and hasClickAction())

    /**
     * Taps every choice row, then the first choice in its list, and every radio and switch, through its click
     * action, as TalkBack would, even when scrolled away.
     */
    private fun tapEverything() {
        val rows = openableChoices()
        repeat(rows.fetchSemanticsNodes().size) {
            rows[it].performSemanticsAction(SemanticsActions.OnClick)
            compose.onAllNodes(radios)[0].performSemanticsAction(SemanticsActions.OnClick)
        }
        for (matcher in listOf(radios, isToggleable())) {
            val nodes = compose.onAllNodes(matcher)
            repeat(nodes.fetchSemanticsNodes().size) { nodes[it].performSemanticsAction(SemanticsActions.OnClick) }
        }
    }

    private val groupsWithValues =
        listOf(
            SettingsScreenId.InboxAndReading,
            SettingsScreenId.Writing,
            SettingsScreenId.SwipeActions,
            SettingsScreenId.Appearance,
            SettingsScreenId.PrivacyAndSecurity,
        )

    /** Every group setting, read ([read]) with its defaults or not yet read; [changes] counts each change asked. */
    private fun groupSettings(
        read: Boolean,
        changes: MutableList<Any>,
    ): GroupSettings {
        val record: (Any) -> Unit = { changes += it }
        val appearance =
            AppearanceSettings(
                onModeChange = record,
                onDynamicColorChange = record,
                onDarkMessageBodiesChange = record,
                onGroupByConversationChange = record,
                onDensityChange = record,
                onContactPhotosChange = record,
            )
        val swipe = SwipeSettings(onRightChange = record, onLeftChange = record)
        val settings =
            GroupSettings(
                appearance = appearance,
                swipe = swipe,
                onUndoSendChange = record,
                onCleanLinksChange = record,
                onConfirmLinksChange = record,
                onHideOutsideChange = record,
            )
        if (read) return settings
        return settings.copy(
            appearance =
                appearance.copy(
                    mode = null,
                    dynamicColor = null,
                    darkMessageBodies = null,
                    groupByConversation = null,
                    density = null,
                    contactPhotos = null,
                ),
            swipe = swipe.copy(right = null, left = null),
            undoSendSeconds = null,
            cleanLinks = null,
            confirmLinks = null,
            hideOutside = null,
        )
    }

    /** One composition that each test points at a group in turn: setContent may run only once per test. */
    private var shown by mutableStateOf<Pair<SettingsScreenId, GroupSettings>?>(null)

    private fun showGroups() {
        compose.setContent {
            MailcraneTheme {
                shown?.let { (group, settings) -> SettingsGroupScreen(group, settings, GroupSections(), onBack = {}) }
            }
        }
    }

    @Test
    fun aGroupNotYetReadSelectsNothingShowsNoSwitchAndIgnoresATap() {
        showGroups()
        for (group in groupsWithValues) {
            val changes = mutableListOf<Any>()
            shown = group to groupSettings(read = false, changes)
            compose.waitForIdle()
            selected().assertCountEquals(0)
            toggles().assertCountEquals(0)
            swipeRows().assertCountEquals(0)
            openableChoices().assertCountEquals(0)
            tapEverything()
            assertEquals("$group changed nothing", emptyList<Any>(), changes)
        }
    }

    @Test
    fun onceReadEachGroupShowsItsValuesAndTakesATap() {
        val expected =
            mapOf(
                // Grouping and contact photos are switches; the rest are choices.
                SettingsScreenId.InboxAndReading to (false to true),
                SettingsScreenId.Writing to (true to false),
                SettingsScreenId.SwipeActions to (true to false),
                SettingsScreenId.Appearance to (true to true),
                SettingsScreenId.PrivacyAndSecurity to (false to true),
            )
        showGroups()
        for (group in groupsWithValues) {
            val changes = mutableListOf<Any>()
            shown = group to groupSettings(read = true, changes)
            compose.waitForIdle()
            val (choices, switches) = expected.getValue(group)
            if (choices) {
                // Its value is chosen in the list a row opens (#1281).
                openableChoices()[0].performSemanticsAction(SemanticsActions.OnClick)
                assertTrue("$group selects its value", selected().fetchSemanticsNodes().isNotEmpty())
                compose.onNodeWithText("Cancel").performClick()
                compose.onAllNodes(radios).assertCountEquals(0)
            }
            if (switches) assertTrue("$group shows its switches", toggles().fetchSemanticsNodes().isNotEmpty())
            tapEverything()
            assertTrue("$group took a tap", changes.isNotEmpty())
        }
    }

    @Test
    fun theSwipePreviewDoesNotSwipeUntilBothSwipesAreRead() {
        var swipe by mutableStateOf(SwipeSettings(right = null, left = SwipeAction.DELETE))
        compose.setContent { MailcraneTheme { SwipePreviewSection(swipe) } }
        swipeRows().assertCountEquals(0)
        swipe = SwipeSettings(right = SwipeAction.ARCHIVE, left = SwipeAction.DELETE)
        compose.waitForIdle()
        swipeRows().assertCountEquals(1)
    }

    @Test
    fun readingAndDownloadChoicesSelectNothingAndIgnoreATapUntilRead() {
        val changes = mutableListOf<Any>()
        compose.setContent {
            MailcraneTheme {
                Column {
                    ReadingContent(null, { changes += it }, null, { changes += it })
                    AdvancedContent(null) { changes += it }
                }
            }
        }
        selected().assertCountEquals(0)
        openableChoices().assertCountEquals(0)
        tapEverything()
        assertEquals(emptyList<Any>(), changes)
    }

    @Test
    fun aGroupsStatusIsEmptyUntilItsValuesAreRead() {
        val unread =
            SettingsStatus(
                grouped = null,
                undoSendSeconds = null,
                swipeRight = null,
                swipeLeft = null,
                notificationsOn = null,
                theme = null,
                density = null,
                appLockOn = null,
                backgroundDownload = null,
            )
        val shown = mutableMapOf<SettingsScreenId, Pair<String, String>>()
        compose.setContent {
            MailcraneTheme {
                for (group in SettingsScreenId.entries) {
                    shown[group] = groupStatus(group, unread) to groupStatus(group, SettingsStatus())
                }
            }
        }
        compose.waitForIdle()
        for (group in SettingsScreenId.entries) {
            val (before, after) = shown.getValue(group)
            assertEquals("$group before", "", before)
            if (group in groupsWithValues + SettingsScreenId.Notifications + SettingsScreenId.Advanced) {
                assertTrue("$group after", after.isNotEmpty())
            }
        }
    }

    @Test
    fun theViewModelsHoldNothingUntilTheSettingsAreRead() =
        runTest {
            val settings = GatedAppSettings()
            settings.stored.setUndoSendSeconds(10)
            settings.stored.setThemeMode(ThemeMode.DARK)
            settings.stored.setMailboxDensity(MailboxDensity.COMPACT)
            settings.stored.setNotificationsEnabled(false)
            settings.stored.setAppLockEnabled(true)
            settings.stored.setBackgroundDownload(BackgroundDownloadSetting.NEVER)
            settings.stored.setMarkReadMode(MarkReadMode.MANUAL)
            val app = ApplicationProvider.getApplicationContext<Application>()
            val main = SettingsViewModel(settings)
            val reading = ReadingSettingsViewModel(settings)
            val advanced = AdvancedSettingsViewModel(settings)
            val notifications = NotificationSettingsViewModel(settings, MailNotifier(app))
            val lock = AppLockSettingsViewModel(settings, AppLock(settings))
            val flows =
                listOf(
                    main.cleanLinks,
                    main.confirmLinks,
                    main.undoSendSeconds,
                    main.themeMode,
                    main.dynamicColor,
                    main.darkMessageBodies,
                    main.groupByConversation,
                    main.mailboxDensity,
                    main.contactPhotos,
                    main.hideContentOutsideApp,
                    main.swipeRight,
                    main.swipeLeft,
                    reading.markReadMode,
                    reading.afterMoveAction,
                    advanced.backgroundDownload,
                    notifications.enabled,
                    notifications.alwaysOn,
                    lock.enabled,
                    lock.timeoutSeconds,
                    lock.allowScreenshots,
                )
            for (flow in flows) backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { flow.collect {} }
            for (flow in flows) assertNull(flow.value)
            settings.open()
            for (flow in flows) assertTrue(flow.value != null)
            assertEquals(10, main.undoSendSeconds.value)
            assertEquals(ThemeMode.DARK, main.themeMode.value)
            assertEquals(MailboxDensity.COMPACT, main.mailboxDensity.value)
            assertEquals(false, notifications.enabled.value)
            assertEquals(true, lock.enabled.value)
            assertEquals(BackgroundDownloadSetting.NEVER, advanced.backgroundDownload.value)
            assertEquals(MarkReadMode.MANUAL, reading.markReadMode.value)
        }

    @Test
    fun notificationsAndAppLockShowNoSwitchUntilRead() {
        val settings = GatedAppSettings()
        runBlocking {
            settings.stored.setAppLockEnabled(true)
            settings.stored.setNotificationsEnabled(true)
        }
        val app = ApplicationProvider.getApplicationContext<Application>()
        val notifications = NotificationSettingsViewModel(settings, MailNotifier(app))
        val lock = AppLockSettingsViewModel(settings, AppLock(settings))
        compose.setContent {
            MailcraneTheme {
                Column {
                    NotificationsSection(viewModel = notifications)
                    AppLockSection(viewModel = lock)
                }
            }
        }
        // No switch, so nothing a tap could change.
        toggles().assertCountEquals(0)
        selected().assertCountEquals(0)
        settings.open()
        compose.waitForIdle()
        // Notifications and always-on sync; the app lock, and with it on, screenshots.
        toggles().assertCountEquals(4)
    }
}
