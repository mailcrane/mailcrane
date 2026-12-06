package app.mailcrane.settings

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.SaveSentSetting
import app.mailcrane.security.APP_LOCK_TIMEOUT_CHOICES
import app.mailcrane.security.AppLock
import app.mailcrane.settings.groups.GroupSections
import app.mailcrane.settings.groups.GroupSettings
import app.mailcrane.settings.groups.SettingsGroupScreen
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #1281: each multiple-choice setting is one row that opens its list of choices. */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ChoiceRowTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private val options = listOf(ChoiceOption("a", "Apple"), ChoiceOption("b", "Banana"), ChoiceOption("c", "Cherry"))

    @Test
    fun theRowShowsItsValueAndItsListPicksAndCloses() {
        var current by mutableStateOf<String?>("b")
        val picked = mutableListOf<String>()
        compose.setContent {
            MailcraneTheme {
                ChoiceRow(
                    title = "Fruit",
                    valueLabel = options.firstOrNull { it.value == current }?.label,
                    options = options,
                    selected = current,
                    onSelect = {
                        picked += it
                        current = it
                    },
                )
            }
        }
        // No radio button until the row is tapped.
        compose.onAllNodes(isRadioButton).assertCountEquals(0)
        compose.choiceRow("Fruit").assertTextContains("Banana").performClick()
        assertEquals(listOf("Apple", "Banana", "Cherry"), compose.choiceLabels())
        compose.choice("Banana").assertIsSelected()
        compose.onAllNodes(isRadioButton and isSelected()).assertCountEquals(1)
        compose.choice("Cherry").performClick()
        assertEquals(listOf("c"), picked)
        compose.onAllNodes(isRadioButton).assertCountEquals(0)
        compose.choiceRow("Fruit").assertTextContains("Cherry")
    }

    @Test
    fun cancelChangesNothing() {
        // Back calls the same onDismissRequest as Cancel.
        val picked = mutableListOf<String>()
        compose.setContent {
            MailcraneTheme { ChoiceRow("Fruit", "Apple", options, selected = "a", onSelect = { picked += it }) }
        }
        compose.choiceRow("Fruit").performClick()
        compose.onNodeWithText("Cancel").performClick()
        compose.onAllNodes(isRadioButton).assertCountEquals(0)
        assertEquals(emptyList<String>(), picked)
    }

    @Test
    fun aValueNotReadYetShowsNothingAndDoesNotOpen() {
        val picked = mutableListOf<String>()
        compose.setContent {
            MailcraneTheme { ChoiceRow("Fruit", "Apple", options, selected = null, onSelect = { picked += it }) }
        }
        compose.onNodeWithText("Apple").assertDoesNotExist()
        compose.choiceRow("Fruit").performClick()
        compose.onAllNodes(isRadioButton).assertCountEquals(0)
        compose.onNodeWithText("Cancel").assertDoesNotExist()
        assertEquals(emptyList<String>(), picked)
    }

    @Test
    fun talkBackSaysTheTapOpensTheList() {
        compose.setContent { MailcraneTheme { ChoiceRow("Fruit", "Apple", options, selected = "a", onSelect = {}) } }
        val row = compose.choiceRow("Fruit").fetchSemanticsNode()
        assertEquals("open the list", row.config[SemanticsActions.OnClick].label)
    }

    @Test
    fun undoSendOffersItsChoicesInOrder() {
        var seconds by mutableStateOf<Int?>(10)
        compose.setContent {
            MailcraneTheme {
                SettingsGroupScreen(
                    SettingsScreenId.General,
                    GroupSettings(undoSendSeconds = seconds, onUndoSendChange = { seconds = it }),
                    GroupSections(),
                    onBack = {},
                )
            }
        }
        compose.choiceRow("Undo send").assertTextContains("10 seconds").performClick()
        assertEquals(listOf("Off", "5 seconds", "10 seconds", "20 seconds", "30 seconds"), compose.choiceLabels())
        assertEquals(UNDO_SEND_CHOICES.size, compose.choiceLabels().size)
        compose.choice("10 seconds").assertIsSelected()
        compose.choice("Off").performClick()
        assertEquals(0, seconds)
    }

    @Test
    fun theAppLockTimeoutIsOneRow() {
        val settings = FakeAppSettings()
        runBlocking { settings.setAppLockEnabled(true) }
        val lock = AppLockSettingsViewModel(settings, AppLock(settings))
        compose.setContent { MailcraneTheme { AppLockSection(viewModel = lock) } }
        compose.choiceRow("Lock after").assertTextContains("1 minute").performClick()
        assertEquals(APP_LOCK_TIMEOUT_CHOICES.size, compose.choiceLabels().size)
        compose.choice("1 minute").assertIsSelected()
        compose.choice("Immediately").performClick()
        assertEquals(0, settings.appLockTimeoutSeconds.value)
    }

    @Test
    fun theColourListHasAutomaticThenEachSwatchByName() {
        var chosen by mutableStateOf<Int?>(2)
        compose.setContent {
            MailcraneTheme { AccountColorContent(AccountColorState(chosen = chosen, automatic = 3)) { chosen = it } }
        }
        // The row names the colour beside its dot.
        compose.choiceRow("Account colour").assertTextContains("Green").performClick()
        val names = listOf("Blue", "Pink", "Green", "Orange", "Purple", "Teal", "Red", "Brown")
        assertEquals(listOf("Automatic") + names, compose.choiceLabels())
        compose.choice("Green").assertIsSelected()
        compose.choice("Automatic").performScrollTo().performClick()
        assertNull(chosen)
        compose.choiceRow("Account colour").assertTextContains("Automatic")
    }

    @Test
    fun aColourOutsideThePaletteIsNamedAsDrawnAndNothingIsChosen() {
        val state = AccountColorState(chosen = 11, automatic = 3)
        compose.setContent { MailcraneTheme { AccountColorContent(state) {} } }
        compose.choiceRow("Account colour").assertTextContains("Orange").performClick()
        compose.onAllNodes(isRadioButton and isSelected()).assertCountEquals(0)
    }

    @Test
    fun theSentCopiesListKeepsTheAutomaticSummary() {
        compose.setContent { MailcraneTheme { SaveSentContent(SaveSentSetting.ON) {} } }
        compose.choiceRow("Save sent messages to the Sent folder").assertTextContains("On").performClick()
        assertEquals(listOf("Automatic", "On", "Off"), compose.choiceLabels())
        compose.choice("Automatic").assertTextContains("such as Gmail", substring = true)
        compose.choice("On").assertIsSelected()
    }

    @Test
    @Config(fontScale = 2.0f)
    fun atTwiceTheTextSizeTheListScrolls() {
        val state = AccountColorState(chosen = null, automatic = 3)
        compose.setContent { MailcraneTheme { AccountColorContent(state) {} } }
        compose.choiceRow("Account colour").performClick()
        compose.onNode(hasScrollAction() and hasAnyDescendant(isRadioButton)).assertExists()
        compose.choice("Brown").performScrollTo().assertIsDisplayed()
    }

    /** No settings screen but the rule editor shows a radio button until a row is tapped. */
    @Test
    fun noSettingsScreenShowsARadioButton() {
        val settings = FakeAppSettings()
        runBlocking { settings.setAppLockEnabled(true) }
        val lock = AppLockSettingsViewModel(settings, AppLock(settings))
        val account = AccountSummary(7, "ann@example.com", "Ann")
        val sections =
            GroupSections(
                reading = { ReadingContent(MarkReadMode.ON_OPEN, {}, AfterMoveAction.LIST, {}) },
                startView = { StartViewContent(listOf(account), StartView.Last) {} },
                appLock = { AppLockSection(viewModel = lock) },
                advanced = { AdvancedContent(BackgroundDownloadSetting.WIFI_ONLY) {} },
            )
        var screen by mutableStateOf<SettingsScreenId?>(null)
        compose.setContent {
            MailcraneTheme {
                when (val shown = screen) {
                    null ->
                        Column {
                            AccountRowsContent(
                                account = account,
                                state = AccountPageState(),
                                onNotifications = {},
                                onOpen = {},
                                signInAgain = {},
                                yourName = {},
                                signature = {},
                                sentCopies = { SaveSentContent(SaveSentSetting.AUTOMATIC) {} },
                                colour = { AccountColorContent(AccountColorState(chosen = null, automatic = 3)) {} },
                                advanced = {},
                            )
                        }
                    SettingsScreenId.Top -> SettingsContent(onBack = {})
                    else -> SettingsGroupScreen(shown, GroupSettings(), sections, onBack = {})
                }
            }
        }
        compose.onAllNodes(isRadioButton).assertCountEquals(0)
        for (id in SettingsScreenId.entries) {
            screen = id
            compose.waitForIdle()
            compose.onAllNodes(isRadioButton).assertCountEquals(0)
        }
    }
}
