package app.mailcrane.settings

import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.RuleActionInfo
import app.mailcrane.core.RuleConditionInfo
import app.mailcrane.core.RuleInfo
import app.mailcrane.core.RulePrefill
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RuleDraftTest {
    @Test
    fun aCompleteDraftBecomesARule() {
        val draft =
            RuleDraft(
                name = " Newsletters ",
                matchAll = false,
                conditions =
                    listOf(
                        ConditionDraft(ConditionKind.FROM, " news@shop.example "),
                        ConditionDraft(ConditionKind.HAS_ATTACHMENT),
                        ConditionDraft(ConditionKind.OLDER_THAN, "30"),
                    ),
                actions = listOf(ActionDraft(ActionKind.MARK_READ), ActionDraft(ActionKind.MOVE, 9)),
            )
        val input = draft.toInput(accountId = 3)!!
        assertEquals("Newsletters", input.name)
        assertEquals(3L, input.accountId)
        assertEquals(false, input.matchAll)
        assertEquals(
            listOf(
                RuleConditionInfo.From("news@shop.example"),
                RuleConditionInfo.HasAttachment,
                RuleConditionInfo.OlderThanDays(30u),
            ),
            input.conditions,
        )
        assertEquals(listOf(RuleActionInfo.MarkRead, RuleActionInfo.Move(9)), input.actions)
        // And back.
        assertEquals(
            draft.copy(
                id = 5,
                name = "Newsletters",
                conditions =
                    draft.conditions.map {
                        it.copy(text = it.text.trim())
                    },
            ),
            RuleDraft.of(RuleInfo(5, input)),
        )
    }

    @Test
    fun incompleteDraftsAreRefused() {
        assertNull(RuleDraft(name = "").toInput(1))
        assertNull(RuleDraft(name = "x", conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, " "))).toInput(1))
        assertNull(
            RuleDraft(name = "x", conditions = listOf(ConditionDraft(ConditionKind.OLDER_THAN, "soon"))).toInput(1),
        )
        assertNull(
            RuleDraft(
                name = "x",
                conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "a")),
                actions = listOf(ActionDraft(ActionKind.MOVE)),
            ).toInput(1),
        )
        assertNull(RuleDraft(name = "x", conditions = emptyList()).toInput(1))
    }

    @Test
    fun fromAMessageItsSenderIsTheCondition() {
        val d = RuleDraft.fromSender("news@shop.example")
        assertEquals(listOf(ConditionDraft(ConditionKind.FROM, "news@shop.example")), d.conditions)
        assertNull("a folder still has to be picked", d.toInput(1))
        assertEquals(RuleDraft(name = "x").thisAccountOnly, true)
        assertEquals(null, RuleDraft(name = "x", thisAccountOnly = false).toInput(1)?.accountId)
    }

    @Test
    fun aSenderShownWithAHiddenCharacterOffersNoRule() {
        // #2585: core shows "pay\u200Bpal@x" as "pay\uFFFDpal@x", which matches no stored address.
        assertFalse(RuleDraft.canMatchSender("pay\uFFFDpal@example.com"))
        // #2612 review: a message with no From opens the editor as before, not the hidden-characters note.
        assertTrue(RuleDraft.canMatchSender(""))
        assertTrue(RuleDraft.canMatchSender("news@shop.example"))
        // #2583: a joiner an IDN domain allows is shown as it is, so its rule can match.
        assertTrue(RuleDraft.canMatchSender("ali@\u0645\u06cc\u200c\u062e\u0648\u0627\u0647\u0645.ir"))
    }

    @Test
    fun aMoveIntoAFolderThatCantTakeMessagesIsClearedForTheEditor() {
        // #465: the editor shows no folder picked, saving asks for one, and a real folder saves.
        val starred =
            FolderSummary(
                id = 11,
                displayName = "Starred",
                role = FolderRole.STARRED,
                depth = 0u,
                unreadCount = 0u,
                canTakeMoves = false,
            )
        val receipts = FolderSummary(id = 12, displayName = "Receipts", role = null, depth = 0u, unreadCount = 0u)
        val opened =
            RuleDraft(
                name = "Old",
                conditions = listOf(ConditionDraft(ConditionKind.SUBJECT, "sale")),
                actions = listOf(ActionDraft(ActionKind.MARK_READ), ActionDraft(ActionKind.MOVE, starred.id)),
            ).withoutVirtualTargets(listOf(starred, receipts))
        assertEquals(listOf(ActionDraft(ActionKind.MARK_READ), ActionDraft(ActionKind.MOVE, null)), opened.actions)
        // A rename alone isn't enough: the move needs a folder (the editor then says so).
        assertNull(opened.copy(name = "Renamed").toInput(accountId = 1))
        val fixed =
            opened.copy(actions = listOf(ActionDraft(ActionKind.MARK_READ), ActionDraft(ActionKind.MOVE, receipts.id)))
        assertEquals(
            listOf(RuleActionInfo.MarkRead, RuleActionInfo.Move(receipts.id)),
            fixed.toInput(accountId = 1)?.actions,
        )
        // A folder that takes moves, or one not in the list (another account's), is kept.
        val kept =
            RuleDraft(actions = listOf(ActionDraft(ActionKind.MOVE, receipts.id), ActionDraft(ActionKind.MOVE, 99)))
        assertEquals(kept, kept.withoutVirtualTargets(listOf(starred, receipts)))
    }

    private val prefill =
        RulePrefill(
            accountId = 2,
            folderId = 20,
            fromAddress = "news@shop.example",
            fromName = "Shop",
            fromDomain = "@shop.example",
            listId = "<deals.shop.example>",
            subject = "Weekly deals",
        )

    @Test
    fun aQuickRuleStartsWithTheChosenMatchAndAction() {
        val action = ActionDraft(ActionKind.ARCHIVE)
        val expected =
            mapOf(
                QuickMatch.SENDER to ConditionDraft(ConditionKind.FROM, "news@shop.example"),
                QuickMatch.DOMAIN to ConditionDraft(ConditionKind.FROM, "@shop.example"),
                QuickMatch.LIST to ConditionDraft(ConditionKind.LIST_ID, "<deals.shop.example>"),
                QuickMatch.SUBJECT to ConditionDraft(ConditionKind.SUBJECT, "Weekly deals"),
            )
        for ((match, condition) in expected) {
            val draft = RuleDraft.fromPrefill(prefill, match, action)
            assertEquals(listOf(condition), draft.conditions)
            assertEquals(listOf(action), draft.actions)
            assertTrue(draft.thisAccountOnly)
        }
    }

    @Test
    fun aQuickRuleOffersOnlyWhatTheMessageHas() {
        assertEquals(QuickMatch.entries, QuickMatch.offered(prefill))
        assertEquals(QuickMatch.LIST, QuickMatch.default(prefill))
        val plain = prefill.copy(listId = null, fromDomain = null)
        assertEquals(listOf(QuickMatch.SENDER, QuickMatch.SUBJECT), QuickMatch.offered(plain))
        assertEquals(QuickMatch.SENDER, QuickMatch.default(plain))
        val nothing = plain.copy(fromAddress = null, subject = "  ")
        assertNull(QuickMatch.default(nothing))
    }

    @Test
    fun aSenderWithHiddenCharactersLeavesOnlyTheSenderOut() {
        // #2860 review: it blocked the whole sheet, the list rule too.
        val hidden = prefill.copy(fromAddress = "news\uFFFD@shop.example", fromDomain = "@shop\uFFFD.example")
        assertEquals(listOf(QuickMatch.LIST, QuickMatch.SUBJECT), QuickMatch.offered(hidden))
        assertEquals(QuickMatch.LIST, QuickMatch.default(hidden))
    }
}
