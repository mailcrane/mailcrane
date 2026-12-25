package app.mailcrane.settings

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The name a rule saved with a blank name gets (#2333). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class MadeUpRuleNameTest {
    private val res = ApplicationProvider.getApplicationContext<Application>().resources
    private val reading = FolderSummary(id = 5, displayName = "Reading", role = null, depth = 0u, unreadCount = 0u)
    private val inbox =
        FolderSummary(id = 6, displayName = "INBOX", role = FolderRole.INBOX, depth = 0u, unreadCount = 0u)

    private fun name(
        conditions: List<ConditionDraft>,
        actions: List<ActionDraft>,
    ) = madeUpRuleName(RuleDraft(conditions = conditions, actions = actions), listOf(reading, inbox), res)

    @Test
    fun theFirstConditionAndActionNameTheRule() {
        assertEquals(
            "From @example.org → Reading",
            name(listOf(ConditionDraft(ConditionKind.FROM, " @example.org ")), listOf(ActionDraft(ActionKind.MOVE, 5))),
        )
        assertEquals(
            "Subject “invoice” → Mark read",
            name(listOf(ConditionDraft(ConditionKind.SUBJECT, "invoice")), listOf(ActionDraft(ActionKind.MARK_READ))),
        )
        assertEquals(
            "To or Cc me@x.org → Inbox",
            name(listOf(ConditionDraft(ConditionKind.TO_CC, "me@x.org")), listOf(ActionDraft(ActionKind.MOVE, 6))),
        )
        assertEquals(
            "Older than 30 days → Archive",
            name(listOf(ConditionDraft(ConditionKind.OLDER_THAN, "30")), listOf(ActionDraft(ActionKind.ARCHIVE))),
        )
        assertEquals(
            "List news.example.org, and 2 more → Flag",
            name(
                listOf(
                    ConditionDraft(ConditionKind.LIST_ID, "news.example.org"),
                    ConditionDraft(ConditionKind.HAS_ATTACHMENT),
                    ConditionDraft(ConditionKind.SUBJECT, "x"),
                ),
                listOf(ActionDraft(ActionKind.FLAG), ActionDraft(ActionKind.MARK_READ)),
            ),
        )
        assertEquals(
            "Has attachment → Move to",
            name(listOf(ConditionDraft(ConditionKind.HAS_ATTACHMENT)), listOf(ActionDraft(ActionKind.MOVE, null))),
        )
    }

    @Test
    fun aMoveToAFolderWhoseNameShowsNothingNamesItAnUnnamedFolder() {
        // #2871: it read "From a → " with nothing after the arrow.
        val blank = FolderSummary(id = 7, displayName = "", role = null, depth = 0u, unreadCount = 0u)
        assertEquals(
            res.getString(R.string.rule_name_format, "From a", res.getString(R.string.folder_unnamed)),
            madeUpRuleName(
                RuleDraft(
                    conditions = listOf(ConditionDraft(ConditionKind.FROM, "a")),
                    actions = listOf(ActionDraft(ActionKind.MOVE, 7)),
                ),
                listOf(reading, blank),
                res,
            ),
        )
    }

    @Test
    fun aLongValueIsCutOnOneLine() {
        val long = "a".repeat(39) + "😀" + "tail"
        assertEquals(
            "Subject “" + "a".repeat(39) + "…” → Delete",
            name(listOf(ConditionDraft(ConditionKind.SUBJECT, long)), listOf(ActionDraft(ActionKind.DELETE))),
        )
        assertEquals(
            "Subject “two lines” → Delete",
            name(listOf(ConditionDraft(ConditionKind.SUBJECT, "two\nlines")), listOf(ActionDraft(ActionKind.DELETE))),
        )
    }

    @Test
    fun nothingToNameGivesNoName() {
        assertEquals("", name(listOf(ConditionDraft(ConditionKind.FROM, " ")), listOf(ActionDraft())))
        assertEquals("", name(emptyList(), listOf(ActionDraft())))
        assertEquals("", name(listOf(ConditionDraft(ConditionKind.FROM, "a")), emptyList()))
        assertEquals("", name(listOf(ConditionDraft(ConditionKind.OLDER_THAN, "x")), listOf(ActionDraft())))
    }
}
