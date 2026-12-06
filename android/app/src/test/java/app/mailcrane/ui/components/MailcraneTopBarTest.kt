package app.mailcrane.ui.components

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isHeading
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.a11y.assertAccessible
import app.mailcrane.a11y.cutOff
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.settings.AboutContent
import app.mailcrane.settings.AppVersion
import app.mailcrane.settings.LicencesContent
import app.mailcrane.settings.OssLicences
import app.mailcrane.settings.RuleDraft
import app.mailcrane.settings.RuleEditor
import app.mailcrane.settings.RulesList
import app.mailcrane.settings.RulesState
import app.mailcrane.settings.SettingsContent
import app.mailcrane.ui.compose.ComposeActions
import app.mailcrane.ui.compose.ComposeContent
import app.mailcrane.ui.compose.ComposeUiState
import app.mailcrane.ui.folders.ManageFoldersContent
import app.mailcrane.ui.folders.ManageFoldersState
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * #1379: a fixed title (a screen's name) is never cut short or broken under the bar's buttons. At 200 % text with
 * Display size Large, about 308 dp wide, it shrinks to fit beside the buttons, or goes whole on a line under them.
 * Native graphics, so text is measured as on a device.
 */
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rUS-w308dp-h700dp")
class MailcraneTopBarTest {
    @get:Rule
    val compose = createComposeRule()

    private var fontScale by mutableFloatStateOf(2f)

    private fun show(content: @Composable () -> Unit) =
        compose.setContent {
            val base = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(base.density, fontScale)) {
                MailcraneTheme { content() }
            }
        }

    private fun string(id: Int) = ApplicationProvider.getApplicationContext<Application>().getString(id)

    private val folders = listOf(FolderSummary(1, "INBOX", FolderRole.INBOX, 0u, 3u))

    @Test
    fun newRule() {
        show { RuleEditor(draft = RuleDraft(), folders = folders, onChange = {}, onSave = {}, onCancel = {}) }
        compose.assertTopBarTitleWhole(string(R.string.rules_new))
        compose.assertAccessible("new rule at 2.0, 308 dp")
    }

    @Test
    fun editRule() {
        show { RuleEditor(draft = RuleDraft(id = 4), folders = folders, onChange = {}, onSave = {}, onCancel = {}) }
        compose.assertTopBarTitleWhole(string(R.string.rules_edit))
    }

    @Test
    fun newMessage() {
        show {
            ComposeContent(
                ComposeUiState(accounts = listOf(AccountSummary(1, "ann@example.org", "Ann")), fromAccountId = 1),
                ComposeActions(),
            )
        }
        compose.assertTopBarTitleWhole(string(R.string.compose_title))
        compose.assertAccessible("compose at 2.0, 308 dp")
    }

    @Test
    fun rules() {
        show {
            RulesList(
                state = RulesState(loading = false),
                snackbar = SnackbarHostState(),
                onBack = {},
                onAdd = {},
                onOpen = {},
                onEnabled = { _, _ -> },
                onMove = { _, _ -> },
                accountName = "ana@example.org",
            )
        }
        compose.assertTopBarTitleWhole(string(R.string.rules_title))
        compose.onNodeWithTag("rules-account", useUnmergedTree = true).assertExists()
    }

    @Test
    fun manageFolders() {
        show {
            ManageFoldersContent(
                state = ManageFoldersState(loaded = true, folders = folders, canManage = true),
                onBack = {},
                onCreate = {},
                onRename = {},
                onMove = {},
                onDelete = {},
                onDismiss = {},
                onConfirmCreate = {},
                onConfirmRename = {},
                onConfirmMove = {},
                onConfirmDelete = {},
                accountEmail = "ana@example.org",
            )
        }
        compose.assertTopBarTitleWhole(string(R.string.folders_manage_title))
        // #396: the heading names the account too, wherever the title shows.
        compose.onNode(isHeading() and hasText("ana@example.org", substring = true)).assertExists()
    }

    @Test
    fun settings() {
        show { SettingsContent(onBack = {}) }
        compose.assertTopBarTitleWhole(string(R.string.settings_title))
    }

    @Test
    fun about() {
        show {
            AboutContent(
                version = AppVersion(name = "1.0.0-alpha.1", code = 1, commit = "abc1234"),
                onBack = {},
                onOpen = {},
            )
        }
        compose.assertTopBarTitleWhole(string(R.string.about_title))
    }

    /** #1758 review: the licences list's title is the screen's name, so it isn't cut short either. */
    @Test
    fun licences() {
        show { LicencesContent(OssLicences.EMPTY, onBack = {}) }
        compose.assertTopBarTitleWhole(string(R.string.about_licences))
    }

    /** #1758 review: the heading is read before the buttons beside them too, not only under them. */
    @Test
    @Config(qualifiers = "en-rUS-w411dp-h891dp")
    fun besideTheButtonsTheHeadingIsStillReadFirst() {
        fontScale = 1f
        show { bar("New rule") }
        assertFalse("beside the buttons", titleIsUnderTheButtons())
        val heading = compose.onNode(isHeading()).fetchSemanticsNode()
        assertEquals(-1f, heading.config[SemanticsProperties.TraversalIndex], 0f)
    }

    /**
     * #1758 review: with the title under them, the buttons' row is Material's 64 dp, not a title line's height, and
     * the subtitle is there once.
     */
    @Test
    fun underTheButtonsTheirRowIs64DpAndTheSubtitleShowsOnce() {
        show {
            MailcraneTopBar(
                title = pseudo,
                navigationIcon = { TextButton(onClick = {}) { Text("Cancel") } },
                actions = { TextButton(onClick = {}) { Text("Save") } },
                subtitle = { Text("ann@example.org") },
            )
        }
        assertTrue("under the buttons", titleIsUnderTheButtons())
        val cancel = compose.onNodeWithText("Cancel").getBoundsInRoot()
        val title = compose.onNodeWithTag(TOP_BAR_TITLE_TAG, useUnmergedTree = true).getBoundsInRoot()
        // The row ends 64 dp down; the title's row starts there.
        assertTrue("the buttons fit the row", cancel.bottom.value <= 64f)
        assertEquals(64f, title.top.value, 0.5f)
        compose.onAllNodesWithText("ann@example.org", useUnmergedTree = true).assertCountEquals(1)
    }

    /** Self-review: a subtitle passed without its style still gets its line in the bar, rather than being clipped. */
    @Test
    @Config(qualifiers = "en-rUS-w411dp-h891dp")
    fun aSubtitleWithoutAStyleStillHasRoom() {
        fontScale = 1f
        show {
            Column {
                MailcraneTopBar(
                    title = "Rules",
                    subtitle = { Text("ann@example.org") },
                    navigationIcon = { TextButton(onClick = {}) { Text("Cancel") } },
                )
                Text("content", Modifier.testTag("content"))
            }
        }
        assertFalse("beside the buttons", titleIsUnderTheButtons())
        val subtitle = compose.onNodeWithText("ann@example.org", useUnmergedTree = true).getBoundsInRoot()
        val content = compose.onNodeWithTag("content").getBoundsInRoot()
        assertTrue("the subtitle ends inside the bar", subtitle.bottom <= content.top)
    }

    /** A title much longer than English, as a translation may be: 40 characters, at normal size. */
    private val pseudo = "Ŝéţţîñĝš ƒöŕ ţĥé ðŕåƒţš öñ ţĥîš ðéṽîçé"

    @Composable
    private fun bar(title: String) =
        MailcraneTopBar(
            title = title,
            modifier = Modifier.testTag("bar"),
            navigationIcon = { TextButton(onClick = {}) { Text("Cancel") } },
            actions = { TextButton(onClick = {}) { Text("Save") } },
        )

    @Test
    fun aLongTranslatedTitleGoesUnderTheButtonsEvenAtNormalSize() {
        fontScale = 1f
        show { bar(pseudo) }
        compose.assertTopBarTitleWhole(pseudo)
        assertTrue("under the buttons", titleIsUnderTheButtons())
        // One heading, read before Cancel and Save although it sits under them.
        val heading = compose.onNode(isHeading()).fetchSemanticsNode()
        assertEquals(-1f, heading.config[SemanticsProperties.TraversalIndex], 0f)
    }

    /** #1379: at normal size on a phone the bar is as before: one row, 64 dp, the title beside the buttons. */
    @Test
    @Config(qualifiers = "en-rUS-w411dp-h891dp")
    fun atNormalSizeTheBarIsOneRowOf64Dp() {
        fontScale = 1f
        show { bar("New rule") }
        compose.assertTopBarTitleWhole("New rule")
        assertFalse("beside the buttons", titleIsUnderTheButtons())
        val bar = compose.onNodeWithTag("bar").getBoundsInRoot()
        assertEquals(64f, (bar.bottom - bar.top).value, 0.5f)
    }

    /** A font size changed while the screen is open: the title goes back beside the buttons when it fits again. */
    @Test
    fun theTitleComesBackBesideTheButtonsWhenItFitsAgain() {
        show { bar("Drafts on this device") }
        compose.assertTopBarTitleWhole("Drafts on this device")
        assertTrue("under the buttons at 2.0", titleIsUnderTheButtons())
        fontScale = 1f
        compose.waitForIdle()
        compose.assertTopBarTitleWhole("Drafts on this device")
        assertFalse("beside the buttons at 1.0", titleIsUnderTheButtons())
        fontScale = 2f
        compose.waitForIdle()
        assertTrue("under the buttons at 2.0 again", titleIsUnderTheButtons())
    }

    private fun titleIsUnderTheButtons(): Boolean {
        val title = compose.onNodeWithTag(TOP_BAR_TITLE_TAG, useUnmergedTree = true).getBoundsInRoot()
        val cancel = compose.onNodeWithText("Cancel").getBoundsInRoot()
        return title.top >= cancel.bottom
    }

    /** #1379: the rule editor's two choices each take a line, and neither label breaks inside a word. */
    @Test
    fun theMatchChoicesStackAndBreakOnlyBetweenWords() {
        var scale = 2f
        show {
            RuleEditor(draft = RuleDraft(), folders = folders, onChange = {}, onSave = {}, onCancel = {})
        }
        for (each in listOf(2f, 1f)) {
            scale = each
            fontScale = each
            compose.waitForIdle()
            val all = string(R.string.rules_match_all)
            val any = string(R.string.rules_match_any)
            assertBreaksOnlyBetweenWords(all, layoutOf(all))
            assertBreaksOnlyBetweenWords(any, layoutOf(any))
            val allBounds = compose.onNodeWithText(all, useUnmergedTree = true).getBoundsInRoot()
            val anyBounds = compose.onNodeWithText(any, useUnmergedTree = true).getBoundsInRoot()
            assertTrue("$any under $all at $scale", anyBounds.top >= allBounds.bottom)
        }
    }

    private fun layoutOf(text: String): TextLayoutResult {
        val layouts = mutableListOf<TextLayoutResult>()
        compose
            .onNodeWithText(text, useUnmergedTree = true)
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action
            ?.invoke(layouts)
        return layouts.single()
    }
}

/** Each line of [layout] but the last ends at a space in [text]: no word is broken. */
internal fun assertBreaksOnlyBetweenWords(
    text: String,
    layout: TextLayoutResult,
) {
    assertEquals(text, layout.layoutInput.text.text)
    for (i in 0 until layout.lineCount - 1) {
        val end = layout.getLineEnd(i)
        assertTrue(
            "\"$text\" broken inside a word at $end",
            text.getOrNull(end - 1) == ' ' || text.getOrNull(end) == ' ',
        )
    }
}

/**
 * The top bar's fixed title reads [expected] in full (#1379): not ellipsized or cut off, broken only between words,
 * and clear of every button.
 */
internal fun ComposeContentTestRule.assertTopBarTitleWhole(expected: String) {
    waitForIdle()
    val node = onNodeWithTag(TOP_BAR_TITLE_TAG, useUnmergedTree = true).fetchSemanticsNode()
    val layouts = mutableListOf<TextLayoutResult>()
    node.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts)
    val layout = layouts.single()
    for (i in 0 until layout.lineCount) assertFalse("$expected: line $i ellipsized", layout.isLineEllipsized(i))
    assertFalse("$expected cut off", cutOff(layout))
    assertBreaksOnlyBetweenWords(expected, layout)
    val title = node.boundsInRoot
    for (button in onAllNodes(hasClickAction(), useUnmergedTree = true).fetchSemanticsNodes()) {
        val name =
            button.config.getOrElseNullable(SemanticsProperties.ContentDescription) { null }
                ?: button.config.getOrElseNullable(SemanticsProperties.Text) { null }
        assertFalse("$expected overlaps $name", title.overlaps(button.boundsInRoot))
    }
}
