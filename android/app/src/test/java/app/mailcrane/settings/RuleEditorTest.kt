package app.mailcrane.settings

import android.app.Application
import android.view.View
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsToggleable
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextInputSelection
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import app.mailcrane.R
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.RulePreviewRow
import app.mailcrane.core.RuleValueSuggestion
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class RuleEditorTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun aRefusalIsShownInTheEditor() {
        // #482 review: a save the core refuses opens the editor again; its message must show there, not on the
        // list underneath.
        val snackbar = SnackbarHostState()
        compose.setContent {
            MailcraneTheme {
                RuleEditor(
                    draft = RuleDraft(name = "Old"),
                    folders = emptyList(),
                    onChange = {},
                    onSave = {},
                    onCancel = {},
                    snackbar = snackbar,
                )
                LaunchedEffect(Unit) { snackbar.showSnackbar("Pick another folder") }
            }
        }
        compose.onNodeWithText("Pick another folder").assertIsDisplayed()
    }

    @Test
    fun eachEditorSwitchIsOneToggleNamedByItsLabel() {
        // #593: the label and the Switch were two nodes, so TalkBack said "Switch, on" without saying which.
        var draft by mutableStateOf(RuleDraft(name = "Old"))
        compose.setContent {
            MailcraneTheme {
                RuleEditor(draft = draft, folders = emptyList(), onChange = { draft = it }, onSave = {}, onCancel = {})
            }
        }
        val isSwitch = SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Switch)
        compose.onAllNodes(isSwitch).assertCountEquals(3)
        for ((label, value) in listOf<Pair<String, (RuleDraft) -> Boolean>>(
            "Don’t run later rules on it" to { it.stopProcessing },
            "Only this account" to { it.thisAccountOnly },
            "On" to { it.enabled },
        )) {
            val before = value(draft)
            compose
                .onNode(hasText(label) and isSwitch)
                .performScrollTo()
                .assertIsToggleable()
            // A tap on the label toggles it.
            compose.onNodeWithText(label).performClick()
            assertEquals(label, !before, value(draft))
        }
    }

    @Test
    fun runNowWaitsForASaveAndSaysSo() {
        // #1391: with unsaved edits Run now would run the saved rule, not the one on screen.
        var blocked by mutableStateOf<Int?>(R.string.rules_run_now_save_first)
        var ran = 0
        compose.setContent {
            MailcraneTheme {
                RuleEditor(
                    draft = RuleDraft(id = 4, name = "Shop"),
                    folders = emptyList(),
                    onChange = {},
                    onSave = {},
                    onCancel = {},
                    onRunNow = { ran++ },
                    runNowBlocked = blocked,
                )
            }
        }
        val hint = "Save your changes, then open the rule again to run it."
        val button = compose.onNode(hasText("Run on the inbox now") and hasClickAction())
        button.performScrollTo().assertIsNotEnabled()
        // TalkBack hears why it can't be used on the button itself, once; the line under it shows it.
        button.assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, hint))
        compose.onNodeWithTag(RUN_NOW_REASON_TAG, useUnmergedTree = true).assertExists()
        compose.onAllNodesWithText(hint, useUnmergedTree = true).assertCountEquals(0)
        button.performClick()
        assertEquals(0, ran)

        blocked = null
        button.assertIsEnabled()
        assertFalse(
            button.fetchSemanticsNode().config.contains(SemanticsProperties.StateDescription),
        )
        compose.onNodeWithTag(RUN_NOW_REASON_TAG, useUnmergedTree = true).assertDoesNotExist()
        button.performClick()
        assertEquals(1, ran)

        // #1391 review: while the rules load, off with nothing said.
        blocked = RUN_NOW_WAIT
        button.assertIsNotEnabled()
        assertFalse(
            button.fetchSemanticsNode().config.contains(SemanticsProperties.StateDescription),
        )
        compose.onNodeWithTag(RUN_NOW_REASON_TAG, useUnmergedTree = true).assertDoesNotExist()
    }

    // The pickers: read-only dropdowns. (A value field with suggestions is an editable one, as Material makes it.)
    private val isDropdown =
        SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.DropdownList) and !hasSetTextAction()

    @Test
    fun aConditionFieldOffersValuesFromMailAndPicksOne() {
        // #2333: the menu shows exactly what the core suggests; picking one puts its value in the condition.
        var draft by mutableStateOf(RuleDraft(conditions = listOf(ConditionDraft(ConditionKind.FROM, ""))))
        val asks = mutableListOf<Triple<Int, ConditionKind, String>>()
        val suggestions =
            RuleSuggestions(
                0,
                ConditionKind.FROM,
                "",
                listOf(
                    RuleValueSuggestion("ann@example.org", "Ann <ann@example.org>", "", 12u),
                    RuleValueSuggestion("@example.org", "@example.org", "", 30u),
                ),
            )
        compose.setContent {
            MailcraneTheme {
                RuleEditor(
                    draft = draft,
                    folders = emptyList(),
                    onChange = { draft = it },
                    onSave = {},
                    onCancel = {},
                    suggestions = suggestions,
                    onAskSuggestions = { i, k, p -> asks += Triple(i, k, p) },
                )
            }
        }
        compose.onNodeWithTag("rule-condition-value").performClick()
        compose.waitForIdle()
        assertEquals(Triple(0, ConditionKind.FROM, ""), asks.first())
        val shown = compose.onAllNodesWithTag("rule-suggestion")
        shown.assertCountEquals(2)
        compose.onNodeWithText("Ann <ann@example.org>", substring = true).assertExists()
        compose.onNodeWithText("12 messages").assertExists()
        compose.onAllNodesWithText("@example.org", substring = true).assertCountEquals(2)
        shown[0].performClick()
        assertEquals("ann@example.org", draft.conditions.single().text)
        compose.onAllNodesWithTag("rule-suggestion").assertCountEquals(0)
    }

    @Test
    fun noSuggestionsMeansNoMenu() {
        var draft by mutableStateOf(RuleDraft(conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, ""))))
        compose.setContent {
            MailcraneTheme {
                RuleEditor(
                    draft = draft,
                    folders = emptyList(),
                    onChange = { draft = it },
                    onSave = {},
                    onCancel = {},
                    suggestions = RuleSuggestions(0, ConditionKind.SUBJECT, "", emptyList()),
                )
            }
        }
        compose.onNodeWithTag("rule-condition-value").performClick()
        compose.onNodeWithTag("rule-condition-value").performTextInput("sale")
        assertEquals("sale", draft.conditions.single().text)
        compose.onAllNodesWithTag("rule-suggestion").assertCountEquals(0)
    }

    @Test
    fun olderThanTakesDigitsAndOffersChoices() {
        var draft by mutableStateOf(RuleDraft(conditions = listOf(ConditionDraft(ConditionKind.OLDER_THAN, ""))))
        compose.setContent {
            MailcraneTheme {
                RuleEditor(draft = draft, folders = emptyList(), onChange = { draft = it }, onSave = {}, onCancel = {})
            }
        }
        compose.onNodeWithTag("rule-condition-value").performTextInput("3 0d")
        assertEquals("30", draft.conditions.single().text)
        compose.onNodeWithText("90 days").performScrollTo().performClick()
        assertEquals("90", draft.conditions.single().text)
    }

    @Test
    fun thePickersAreDropdownsWithTheirValue() {
        // #1316: the condition kind, the action and the folder look and read as dropdowns, with what they hold.
        val folders = listOf(FolderSummary(id = 3, displayName = "Receipts", role = null, depth = 0u, unreadCount = 0u))
        var draft by mutableStateOf(
            RuleDraft(
                conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "x")),
                actions = listOf(ActionDraft(ActionKind.MOVE, null)),
            ),
        )
        compose.setContent {
            MailcraneTheme {
                RuleEditor(draft = draft, folders = folders, onChange = { draft = it }, onSave = {}, onCancel = {})
            }
        }
        compose.onAllNodes(isDropdown).assertCountEquals(3)
        compose.onNode(isDropdown and hasText("Subject")).assertExists()
        compose.onNode(isDropdown and hasText("Move to")).assertExists()
        val folder = compose.onNode(isDropdown and hasText("Pick folder"))
        folder.performScrollTo().performClick()
        compose.onNodeWithText("Receipts").performClick()
        assertEquals(3L, draft.actions.single().folderId)
        compose.onNode(isDropdown and hasText("Receipts")).assertExists()
        compose.onNode(isDropdown and hasText("Subject")).performClick()
        compose.onNodeWithText("Mailing list (List-Id)").performClick()
        assertEquals(ConditionDraft(ConditionKind.LIST_ID, "x"), draft.conditions.single())
    }

    @Test
    fun thePreviewSaysWhatMatchesAndShowsAll() {
        var all = 0
        var preview by mutableStateOf<RulePreviewState>(RulePreviewState.Incomplete)
        compose.setContent {
            MailcraneTheme {
                RuleEditor(
                    draft = RuleDraft(conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "sale"))),
                    folders = emptyList(),
                    onChange = {},
                    onSave = {},
                    onCancel = {},
                    preview = preview,
                    onShowAll = { all++ },
                )
            }
        }
        compose.onNodeWithText("Fill in the conditions to see what matches").assertExists()
        preview = RulePreviewState.Ready(12, listOf(RulePreviewRow(1, "Shop", "Big sale", 0)), all = false)
        compose.onNodeWithText("Matches 12 messages in Inbox").assertExists()
        compose.onNodeWithText("Big sale", substring = true).assertExists()
        compose.onNodeWithText("Show all").performScrollTo().performClick()
        assertEquals(1, all)
        preview = RulePreviewState.Ready(0, emptyList(), all = false)
        compose.onNodeWithText("No messages in Inbox match yet").assertExists()
        compose.onNodeWithText("Show all").assertDoesNotExist()
    }

    @Test
    fun aBlankNameShowsTheNameSaveWillUse() {
        var saved: RuleDraft? = null
        compose.setContent {
            MailcraneTheme {
                RuleEditor(
                    draft =
                        RuleDraft(
                            conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "sale")),
                            actions = listOf(ActionDraft(ActionKind.FLAG)),
                        ),
                    folders = emptyList(),
                    onChange = {},
                    onSave = { saved = it },
                    onCancel = {},
                )
            }
        }
        compose.onNodeWithText("Saved as: Subject “sale” → Flag", useUnmergedTree = true).assertExists()
        compose.onNodeWithText("Save").performClick()
        assertNotNull(saved)
        // A complete rule with no name isn't called incomplete.
        compose.onNodeWithText("Fill in every condition and pick a folder for each move.").assertDoesNotExist()
    }

    @Test
    fun aNameOfOnlyInvisibleCharactersShowsTheNameSaveWillUse() {
        // Review on #2350: U+200B alone is no name; the core would strip it to nothing.
        compose.setContent {
            MailcraneTheme {
                RuleEditor(
                    draft =
                        RuleDraft(
                            name = "\u200B",
                            conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "sale")),
                            actions = listOf(ActionDraft(ActionKind.FLAG)),
                        ),
                    folders = emptyList(),
                    onChange = {},
                    onSave = {},
                    onCancel = {},
                )
            }
        }
        compose.onNodeWithText("Saved as: Subject “sale” → Flag", useUnmergedTree = true).assertExists()
    }

    @Test
    @Config(qualifiers = "w320dp-h640dp")
    fun theFocusedFieldStaysAboveTheKeyboard() {
        // #2357: at 320 dp and 2.0 text the editor didn't shrink for the keyboard (edge to edge, so adjustResize
        // does nothing), and the field being typed in sat under it. The keyboard here is the inset the test sends.
        lateinit var view: View
        compose.setContent {
            view = LocalView.current
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                MailcraneTheme {
                    RuleEditor(
                        draft =
                            RuleDraft(
                                conditions =
                                    listOf(
                                        ConditionDraft(ConditionKind.SUBJECT, "sale"),
                                        ConditionDraft(ConditionKind.FROM, "shop"),
                                        ConditionDraft(ConditionKind.SUBJECT, "offer"),
                                    ),
                            ),
                        folders = emptyList(),
                        onChange = {},
                        onSave = {},
                        onCancel = {},
                    )
                }
            }
        }
        val keyboardTop = compose.showKeyboard(view)
        val fields = compose.onAllNodesWithTag("rule-condition-value")
        compose.assertAboveKeyboard("the name", compose.onNodeWithTag("rule-name"), keyboardTop)
        compose.assertAboveKeyboard("the first value", fields[0], keyboardTop)
        compose.assertAboveKeyboard("the third value", fields[2], keyboardTop)
    }

    @Test
    @Config(qualifiers = "w320dp-h640dp")
    fun theFirstLetterTypedKeepsTheFieldAboveTheKeyboard() {
        // #2375: the first letter in an empty value brings the "Saved as" line under the name, above the field, so
        // the page grew over it and the field's bottom slid under the keyboard after it had been scrolled above it.
        lateinit var view: View
        var draft by mutableStateOf(
            RuleDraft(
                conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "")),
                actions = listOf(ActionDraft(ActionKind.FLAG)),
            ),
        )
        compose.setContent {
            view = LocalView.current
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                MailcraneTheme {
                    RuleEditor(
                        draft = draft,
                        folders = emptyList(),
                        onChange = { draft = it },
                        onSave = {},
                        onCancel = {},
                    )
                }
            }
        }
        val keyboardTop = compose.showKeyboard(view)
        val field = compose.onNodeWithTag("rule-condition-value")
        compose.assertAboveKeyboard("the empty value", field, keyboardTop)
        field.performTextInput("s")
        compose.waitForIdle()
        // The line the first letter brings is there, so the layout above the field did change.
        compose.onNodeWithText("Saved as: Subject “s” → Flag", useUnmergedTree = true).assertExists()
        val bottom = field.getUnclippedBoundsInRoot().bottom
        assertTrue(
            "the value ends at $bottom after a letter, under the keyboard at $keyboardTop",
            bottom <= keyboardTop,
        )
    }

    @Test
    @Config(qualifiers = "w640dp-h360dp-land")
    // Real text measuring, so the value wraps as on a device.
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun aLetterTypedAtTheStartOfALongValueKeepsItsLineInView() {
        // #2375 review: at large text in landscape a 4-line value is taller than the room above the keyboard, and
        // bringing the field's bottom edge into view on every letter scrolled the line being typed on out of sight
        // when the cursor was back on the first line.
        lateinit var view: View
        var draft by mutableStateOf(
            RuleDraft(
                conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, LONG_VALUE)),
                actions = listOf(ActionDraft(ActionKind.FLAG)),
            ),
        )
        compose.setContent {
            view = LocalView.current
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                MailcraneTheme {
                    RuleEditor(
                        draft = draft,
                        folders = emptyList(),
                        onChange = { draft = it },
                        onSave = {},
                        onCancel = {},
                    )
                }
            }
        }
        val keyboardTop = compose.showKeyboard(view)
        val field = compose.onNodeWithTag("rule-condition-value")
        field.requestFocus()
        compose.waitForIdle()
        // The user scrolls back up and puts the cursor at the start to fix a typo.
        field.performScrollTo()
        field.performTextInputSelection(TextRange(0))
        compose.waitForIdle()
        field.performTextInput("x")
        compose.waitForIdle()
        assertEquals("x$LONG_VALUE", draft.conditions[0].text)
        val layouts = mutableListOf<TextLayoutResult>()
        // The text field's own node, not the merged one with its label.
        compose
            .onNodeWithTag("rule-condition-value", useUnmergedTree = true)
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action
            ?.invoke(layouts)
        val layout = layouts.single()
        assertEquals("the value's lines", 4, layout.lineCount)
        val density = view.resources.displayMetrics.density
        // The text sits on the field's bottom padding; four lines fit, so the field doesn't scroll inside.
        val bounds = field.getUnclippedBoundsInRoot()
        val textTop = bounds.bottom - 16.dp - (layout.size.height / density).dp
        val lineTop = textTop + (layout.getLineTop(0) / density).dp
        val lineBottom = textTop + (layout.getLineBottom(0) / density).dp
        val viewportTop = compose.onNode(hasScrollAction()).getBoundsInRoot().top
        assertTrue("the first line starts at $lineTop, above the page's top at $viewportTop", lineTop >= viewportTop)
        assertTrue("the first line ends at $lineBottom, under the keyboard at $keyboardTop", lineBottom <= keyboardTop)
    }

    @Test
    @Config(qualifiers = "w640dp-h360dp-land")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun aLetterThatWrapsOntoAHiddenLineBringsTheCursorIntoView() {
        // #2400: with lines 1 to 3 of a 4-line value on screen and line 4 under the keyboard, a letter typed at the
        // end of line 3 that wraps puts the cursor on line 4. The page must follow it there. Compose's text field
        // brings the cursor into view on each edit, so this passes without code of ours: it guards that behaviour.
        lateinit var view: View
        var draft by mutableStateOf(
            RuleDraft(
                conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, LONG_VALUE)),
                actions = listOf(ActionDraft(ActionKind.FLAG)),
            ),
        )
        compose.setContent {
            view = LocalView.current
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                MailcraneTheme {
                    RuleEditor(
                        draft = draft,
                        folders = emptyList(),
                        onChange = { draft = it },
                        onSave = {},
                        onCancel = {},
                    )
                }
            }
        }
        val keyboardTop = compose.showKeyboard(view)
        val field = compose.onNodeWithTag("rule-condition-value")
        field.requestFocus()
        compose.waitForIdle()
        val density = view.resources.displayMetrics.density
        val page = compose.onNode(hasScrollAction())
        val viewportTop = page.getBoundsInRoot().top
        // The page scrolled so that line 3 ends just above the keyboard: lines 1 to 3 show, line 4 is under it.
        val start = lineSpan(view, 2)
        page.performSemanticsAction(SemanticsActions.ScrollBy) {
            it(0f, (start.bottom - keyboardTop + 2.dp).value * density)
        }
        compose.waitForIdle()
        // The field's top is then above the page's top, so the part of the field on screen before the letter fills
        // the page: bringing that part back into view (#2394) must not undo the cursor's follow.
        val fieldTop = field.getUnclippedBoundsInRoot().top
        assertTrue("the field starts at $fieldTop, below the page's top at $viewportTop", fieldTop <= viewportTop)
        assertTrue("line 1 shows", lineSpan(view, 0).top >= viewportTop)
        assertTrue("line 3 shows", lineSpan(view, 2).bottom <= keyboardTop)
        assertTrue("line 4 is under the keyboard", lineSpan(view, 3).bottom > keyboardTop)
        // The cursor at the end of line 3's last word, then letters until one wraps that word onto line 4, all
        // through the keyboard's connection as on a device.
        val keyboard = compose.keyboardConnection(view)
        val end = textLayout().getLineEnd(2, visibleEnd = true)
        compose.runOnUiThread { keyboard.setSelection(end, end) }
        compose.waitForIdle()
        var typed = 0
        while (typed < 40 && textLayout().getLineForOffset(end + typed) < 3) {
            compose.runOnUiThread { keyboard.commitText("x", 1) }
            compose.waitForIdle()
            typed++
        }
        val layout = textLayout()
        assertEquals("the value's lines once the word wrapped", 4, layout.lineCount)
        assertEquals("the line the cursor is on", 3, layout.getLineForOffset(end + typed))
        val typedValue = LONG_VALUE.substring(0, end) + "x".repeat(typed) + LONG_VALUE.substring(end)
        assertEquals(typedValue, draft.conditions[0].text)
        val cursor = lineSpan(view, 3)
        assertTrue(
            "the cursor's line ends at ${cursor.bottom}, under the keyboard at $keyboardTop",
            cursor.bottom <= keyboardTop,
        )
        assertTrue(
            "the cursor's line starts at ${cursor.top}, above the page's top at $viewportTop",
            cursor.top >= viewportTop,
        )
    }

    @Test
    @Config(qualifiers = "w640dp-h360dp-land")
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun aLetterTypedOnAVisibleLineDoesNotScrollThePage() {
        // #2400: following the cursor moves the page only when the cursor's line was out of sight.
        lateinit var view: View
        var draft by mutableStateOf(
            RuleDraft(
                conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, LONG_VALUE)),
                actions = listOf(ActionDraft(ActionKind.FLAG)),
            ),
        )
        compose.setContent {
            view = LocalView.current
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                MailcraneTheme {
                    RuleEditor(
                        draft = draft,
                        folders = emptyList(),
                        onChange = { draft = it },
                        onSave = {},
                        onCancel = {},
                    )
                }
            }
        }
        compose.showKeyboard(view)
        val field = compose.onNodeWithTag("rule-condition-value")
        field.requestFocus()
        compose.waitForIdle()
        // Line 2 on screen, then the cursor in its middle.
        val layout = textLayout()
        val middle = (layout.getLineStart(1) + layout.getLineEnd(1, visibleEnd = true)) / 2
        val keyboard = compose.keyboardConnection(view)
        compose.runOnUiThread { keyboard.setSelection(middle, middle) }
        compose.waitForIdle()
        val before = lineSpan(view, 1)
        assertTrue("line 2 shows", before.top >= compose.onNode(hasScrollAction()).getBoundsInRoot().top)
        compose.runOnUiThread { keyboard.commitText("x", 1) }
        compose.waitForIdle()
        assertEquals(LONG_VALUE.substring(0, middle) + "x" + LONG_VALUE.substring(middle), draft.conditions[0].text)
        assertEquals("line 2's top after the letter", before.top, lineSpan(view, 1).top)
    }

    /** The value field's text layout, from its own node (not the merged one with its label). */
    private fun textLayout(): TextLayoutResult {
        val layouts = mutableListOf<TextLayoutResult>()
        compose
            .onNodeWithTag("rule-condition-value", useUnmergedTree = true)
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action
            ?.invoke(layouts)
        return layouts.single()
    }

    /**
     * Where the value's [line] is in the root: the text sits on the field's 16 dp bottom padding, and four lines fit,
     * so the field doesn't scroll inside.
     */
    private fun lineSpan(
        view: View,
        line: Int,
    ): DpSpan {
        val layout = textLayout()
        val density = view.resources.displayMetrics.density
        val bounds = compose.onNodeWithTag("rule-condition-value").getUnclippedBoundsInRoot()
        val textTop = bounds.bottom - 16.dp - (layout.size.height / density).dp
        return DpSpan(
            top = textTop + (layout.getLineTop(line) / density).dp,
            bottom = textTop + (layout.getLineBottom(line) / density).dp,
        )
    }

    @Test
    fun aNewCountKeepsTheLastRowsWhileChecking() {
        // #2357: Checking swapped the rows for one line, so the page shrank and grew back and the switch below
        // jumped off screen. The old rows stay, marked stale under the checking line, until a state with no count.
        var preview by mutableStateOf<RulePreviewState>(RulePreviewState.Checking)
        compose.setContent {
            MailcraneTheme { RulePreviewSection(preview = preview, accountName = null, onShowAll = {}) }
        }
        val checking = "Checking…"
        val rows = listOf("Big sale", "Last chance", "New stock")
        // The first count, with nothing before it: only the line.
        compose.onNodeWithText(checking).assertExists()
        rows.forEach { compose.onNodeWithText(it, substring = true).assertDoesNotExist() }
        preview =
            RulePreviewState.Ready(
                5,
                rows.mapIndexed { i, subject -> RulePreviewRow(i.toLong(), "Shop", subject, 0) },
                all = false,
            )
        compose.onNodeWithText("Matches 5 messages in Inbox").assertExists()
        preview = RulePreviewState.Checking
        compose.onNodeWithText(checking).assertExists()
        compose.onNodeWithText("Matches 5 messages in Inbox").assertDoesNotExist()
        // The rows keep their place on screen (no collapse), dimmed, and TalkBack doesn't read them as current.
        val kept = compose.onNodeWithTag(RULE_PREVIEW_STALE_TAG).assertIsDisplayed()
        assertTrue("the old rows keep their height", kept.getBoundsInRoot().height >= (48 * rows.size).dp)
        rows.forEach { compose.onNodeWithText(it, substring = true).assertDoesNotExist() }
        // The line is still the live region TalkBack reads.
        compose
            .onNodeWithText(checking)
            .assert(SemanticsMatcher.keyIsDefined(SemanticsProperties.LiveRegion))
        // A state with no count drops the old rows, and the next check doesn't bring them back.
        preview = RulePreviewState.Incomplete
        rows.forEach { compose.onNodeWithText(it, substring = true).assertDoesNotExist() }
        preview = RulePreviewState.Checking
        rows.forEach { compose.onNodeWithText(it, substring = true).assertDoesNotExist() }
    }
}

/** A line's top and bottom in the root. */
private data class DpSpan(
    val top: Dp,
    val bottom: Dp,
)

/** A subject value that wraps to four lines at 2.0 text in landscape (#2375 review). */
private const val LONG_VALUE =
    "quarterly statement for the joint savings account and the matching card, sent by the bank each month to the old home address, with the yearly summary"
