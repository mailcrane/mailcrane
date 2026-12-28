package app.mailcrane.ui.message

import app.mailcrane.core.AccountSummary
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.Priority
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.UnsubscribeMailto
import app.mailcrane.ui.compose.ComposePrefill
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * #1785, #1786: a message's unsubscribe email and its Move targets come from the message's own account, never from
 * the screen's. The oracle is the account id and folders the fixture gives the message, not the screen's.
 */
class MessageAccountTest {
    private val screenAccount = 1L
    private val ann = AccountSummary(1, "ann@example.org", "Ann")
    private val bo = AccountSummary(2, "bo@example.net", "Bo")
    private val accounts = listOf(ann, bo)
    private val mailto = UnsubscribeMailto("unsub@lists.example.org", "stop", "remove me")

    private val annInbox = FolderSummary(10, "INBOX", FolderRole.INBOX, 0u, 0u)
    private val annProjects = FolderSummary(11, "Projects", null, 0u, 0u)
    private val boInbox = FolderSummary(20, "INBOX", FolderRole.INBOX, 0u, 0u)
    private val boLists = FolderSummary(21, "Lists", null, 0u, 0u)

    private fun message(
        accountId: Long,
        folderId: Long,
    ) = MessageDetail(
        priority = Priority.NORMAL,
        id = 5,
        folderId = folderId,
        from = MessageAddress("News", "news@lists.example.org"),
        to = emptyList(),
        cc = emptyList(),
        date = 1_764_700_000,
        subject = "Weekly news",
        isSeen = true,
        isFlagged = false,
        body = MessageBody.Plain("Hello"),
        attachments = emptyList(),
        accountId = accountId,
    )

    @Test
    fun anotherAccountsMessageIsUnsubscribedFromThatAccount() {
        // Account 2's message, opened from a search of every account in account 1's mailbox.
        val direct = directUnsubscribeFor(message(accountId = 2, folderId = 20), mailto, accounts)
        assertEquals(
            DirectUnsubscribe(2, "bo@example.net", ComposePrefill("unsub@lists.example.org", "stop", "remove me", 2)),
            direct,
        )
    }

    @Test
    fun theScreensOwnAccountsMessageIsUnsubscribedFromIt() {
        val direct = directUnsubscribeFor(message(accountId = 1, folderId = 10), mailto, accounts)
        assertEquals(1L, direct?.accountId)
        assertEquals("ann@example.org", direct?.from)
        assertEquals(1L, direct?.prefill?.accountId)
    }

    @Test
    fun aMessageWithNoKnownAccountOffersNoDirectSend() {
        // No account yet (an older row): never the screen's account; compose only.
        assertNull(directUnsubscribeFor(message(accountId = 0, folderId = 10), mailto, accounts))
        assertNull(knownAccountOf(message(accountId = 0, folderId = 10), accounts))
        // Its account was removed while it was open.
        assertNull(directUnsubscribeFor(message(accountId = 9, folderId = 90), mailto, accounts))
        assertNull(knownAccountOf(message(accountId = 9, folderId = 90), accounts))
    }

    @Test
    fun anAccountThatCantSendOffersNoDirectSend() {
        // A device-only account's message: compose opens instead, and offers an account that can send.
        val deviceOnly = AccountSummary(3, "fixtures@example.org", "Fixtures", canSend = false)
        assertNull(directUnsubscribeFor(message(accountId = 3, folderId = 30), mailto, listOf(ann, deviceOnly)))
    }

    /** #3162: whether the message's own account can send its unsubscribe email; an unknown one is assumed to. */
    @Test
    fun canEmailIsTheMessagesOwnAccounts() {
        val deviceOnly = AccountSummary(3, "fixtures@example.org", "Fixtures", canSend = false)
        val all = listOf(ann, deviceOnly)
        assertFalse(canEmailUnsubscribe(message(accountId = 3, folderId = 30), all))
        assertTrue(canEmailUnsubscribe(message(accountId = 1, folderId = 10), all))
        // Not known: no account yet, or one removed while it was open.
        assertTrue(canEmailUnsubscribe(message(accountId = 0, folderId = 10), all))
        assertTrue(canEmailUnsubscribe(message(accountId = 9, folderId = 90), all))
    }

    @Test
    fun theIdDecidesNotTheAddress() {
        val twin = AccountSummary(3, "ann@example.org", "Ann at work")
        val direct = directUnsubscribeFor(message(accountId = 3, folderId = 30), mailto, listOf(ann, twin))
        assertEquals(3L, direct?.accountId)
        assertEquals(3L, direct?.prefill?.accountId)
    }

    @Test
    fun theBodyLimitAndTheBlankSubjectRuleAreUnchanged() {
        val long = UnsubscribeMailto("unsub@lists.example.org", null, "x".repeat(MAX_DIRECT_BODY + 1))
        assertNull(directUnsubscribeFor(message(accountId = 2, folderId = 20), long, accounts))
        val atLimit = UnsubscribeMailto("unsub@lists.example.org", " ", "x".repeat(MAX_DIRECT_BODY))
        val direct = directUnsubscribeFor(message(accountId = 2, folderId = 20), atLimit, accounts)
        assertEquals("unsubscribe", direct?.prefill?.subject)
        assertEquals(MAX_DIRECT_BODY, direct?.prefill?.body?.length)
    }

    @Test
    fun anotherAccountsMessageMovesOnlyAmongItsOwnFolders() {
        val screenFolders = listOf(annInbox, annProjects)
        val boMessage = message(accountId = 2, folderId = 20)
        val shown = moveFoldersFor(boMessage, screenAccount, screenFolders, listOf(boInbox, boLists))
        assertEquals(listOf(boInbox, boLists), shown)
        assertTrue("no folder of the screen's account", shown.none { it in screenFolders })
    }

    @Test
    fun whileItsAccountsFoldersAreReadNoneIsOffered() {
        val shown = moveFoldersFor(message(accountId = 2, folderId = 20), screenAccount, listOf(annInbox), null)
        assertEquals(emptyList<FolderSummary>(), shown)
    }

    @Test
    fun anotherAccountsListIsNeverOfferedForThisMessage() {
        // Account 2's folders, still held when account 3's message opens (before its read starts).
        val read = 2L to listOf(boInbox, boLists)
        assertEquals(null, foldersReadFor(3, read))
        assertEquals(listOf(boInbox, boLists), foldersReadFor(2, read))
        assertEquals(null, foldersReadFor(2, null))
    }

    @Test
    fun theScreensOwnAccountsMessageMovesAmongTheScreensFolders() {
        val screenFolders = listOf(annInbox, annProjects)
        val annMessage = message(accountId = 1, folderId = 10)
        assertEquals(screenFolders, moveFoldersFor(annMessage, screenAccount, screenFolders, null))
    }

    @Test
    fun aMessageWithNoAccountYetMovesAmongTheScreensFoldersOnlyIfItIsInOne() {
        val screenFolders = listOf(annInbox, annProjects)
        val inScreenFolder = message(accountId = 0, folderId = 10)
        assertEquals(screenFolders, moveFoldersFor(inScreenFolder, screenAccount, screenFolders, null))
        assertEquals(
            emptyList<FolderSummary>(),
            moveFoldersFor(message(accountId = 0, folderId = 20), screenAccount, screenFolders, listOf(boInbox)),
        )
    }

    // #1856 item 1: Create rule files the rule under the message's own account.

    @Test
    fun ruleOfAnotherAccountsMessageIsFiledUnderThatAccount() {
        val screenFolders = listOf(annInbox, annProjects)
        assertEquals(2L, ruleAccountFor(message(accountId = 2, folderId = 20), screenAccount, screenFolders, accounts))
    }

    @Test
    fun ruleOfTheScreensOwnMessageIsFiledUnderTheScreensAccount() {
        val screenFolders = listOf(annInbox, annProjects)
        assertEquals(1L, ruleAccountFor(message(accountId = 1, folderId = 11), screenAccount, screenFolders, accounts))
    }

    @Test
    fun ruleOfAMessageWithNoAccountYetNeedsItsFolderOnTheScreen() {
        val screenFolders = listOf(annInbox, annProjects)
        assertEquals(1L, ruleAccountFor(message(accountId = 0, folderId = 11), screenAccount, screenFolders, accounts))
        assertNull(ruleAccountFor(message(accountId = 0, folderId = 20), screenAccount, screenFolders, accounts))
    }

    @Test
    fun ruleOfARemovedAccountsMessageIsHidden() {
        val screenFolders = listOf(annInbox, annProjects)
        assertNull(ruleAccountFor(message(accountId = 2, folderId = 20), screenAccount, screenFolders, listOf(ann)))
    }

    // #1856 item 4: the folder a moved message went to is looked up in its own account's folders.

    @Test
    fun movedToFolderOfAnotherAccountIsFoundInThatAccountsFolders() {
        val failed = MessageState.Failed(SyncErrorKind.MESSAGE_MOVED, boLists.id, 2)
        val screenFolders = listOf(annInbox, annProjects)
        assertEquals(boLists, movedToFolder(failed, screenAccount, screenFolders, listOf(boInbox, boLists)))
        // Its folders not read yet, or the folder gone: the generic error shows.
        assertNull(movedToFolder(failed, screenAccount, listOf(annInbox, annProjects), null))
        assertNull(movedToFolder(failed, screenAccount, listOf(annInbox, annProjects), listOf(boInbox)))
    }

    @Test
    fun movedToFolderOfTheScreensAccountIsFoundOnTheScreen() {
        val own = MessageState.Failed(SyncErrorKind.MESSAGE_MOVED, annProjects.id, 1)
        assertEquals(annProjects, movedToFolder(own, screenAccount, listOf(annInbox, annProjects), null))
        // No account known: as before, the screen's.
        val unknown = MessageState.Failed(SyncErrorKind.MESSAGE_MOVED, annProjects.id)
        assertEquals(annProjects, movedToFolder(unknown, screenAccount, listOf(annInbox, annProjects), null))
        // Another account's folder is never found among the screen's.
        val other = MessageState.Failed(SyncErrorKind.MESSAGE_MOVED, annProjects.id, 2)
        assertNull(movedToFolder(other, screenAccount, listOf(annInbox, annProjects), listOf(boInbox, boLists)))
        assertNull(movedToFolder(MessageState.Failed(SyncErrorKind.NETWORK), screenAccount, listOf(annInbox), null))
    }
}
