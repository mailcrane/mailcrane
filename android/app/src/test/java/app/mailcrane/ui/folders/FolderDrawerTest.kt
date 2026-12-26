package app.mailcrane.ui.folders

import android.app.Application
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class FolderDrawerTest {
    @get:Rule
    val compose = createComposeRule()

    private val folders =
        listOf(
            FolderSummary(id = 1, displayName = "INBOX", role = FolderRole.INBOX, depth = 0u, unreadCount = 3u),
            FolderSummary(id = 2, displayName = "Sent Items", role = FolderRole.SENT, depth = 0u, unreadCount = 0u),
            FolderSummary(id = 3, displayName = "Work", role = null, depth = 0u, unreadCount = 1u),
            FolderSummary(id = 4, displayName = "Projects", role = null, depth = 1u, unreadCount = 1_500u),
        )

    private fun show(onSelect: (Long) -> Unit = {}) {
        compose.setContent {
            MailcraneTheme { FolderDrawer(folders = folders, selectedFolderId = 1, onSelect = onSelect) }
        }
    }

    @Test
    fun standardFoldersShowTranslatedNamesAndOthersTheirServerName() {
        show()
        compose.onNodeWithContentDescription("Inbox", substring = true).assertExists()
        compose.onNodeWithContentDescription("Sent").assertExists()
        compose.onNodeWithContentDescription("INBOX", substring = true).assertDoesNotExist()
        compose.onNodeWithContentDescription("Sent Items").assertDoesNotExist()
        compose.onNodeWithContentDescription("Work", substring = true).assertExists()
    }

    @Test
    fun gmailsStarredAndImportantShowTheirNamesAndIcons() {
        // #390: they showed "[Gmail]/Starred" and "[Gmail]/Important" with the generic folder icon.
        val gmail =
            listOf(
                FolderSummary(id = 1, displayName = "INBOX", role = FolderRole.INBOX, depth = 0u, unreadCount = 0u),
                FolderSummary(
                    id = 7,
                    displayName = "[Gmail]/Starred",
                    role = FolderRole.STARRED,
                    depth = 0u,
                    unreadCount = 0u,
                ),
                FolderSummary(
                    id = 8,
                    displayName = "[Gmail]/Important",
                    role = FolderRole.IMPORTANT,
                    depth = 0u,
                    unreadCount = 2u,
                ),
            )
        compose.setContent { MailcraneTheme { FolderDrawer(folders = gmail, selectedFolderId = 1, onSelect = {}) } }
        compose.onNodeWithContentDescription("Starred", substring = true).assertExists()
        compose.onNodeWithContentDescription("Important", substring = true).assertExists()
        compose.onNodeWithContentDescription("[Gmail]", substring = true).assertDoesNotExist()
        assertEquals(R.drawable.ic_mc_star, folderIcon(FolderRole.STARRED))
        assertEquals(R.drawable.ic_mc_important, folderIcon(FolderRole.IMPORTANT))
        assertEquals(R.string.folder_starred, roleName(FolderRole.STARRED))
        assertEquals(R.string.folder_important, roleName(FolderRole.IMPORTANT))
    }

    @Test
    fun virtualFoldersAreNeverMoveTargets() {
        // #390: a message is in Starred or Important because of a flag or Gmail's judgement, not a move.
        val starred =
            FolderSummary(
                id = 7,
                displayName = "x",
                role = FolderRole.STARRED,
                depth = 0u,
                unreadCount = 0u,
                canTakeMoves = false,
                canHoldSubfolders = false,
            )
        val important = starred.copy(id = 8, role = FolderRole.IMPORTANT)
        assertEquals(false, starred.takesMoves)
        assertEquals(false, important.takesMoves)
        // #461: nor can a folder be created under them, as the core says (#502); so they have no menu at all,
        // being system folders too, while an ordinary folder has one.
        assertEquals(false, starred.hasFolderMenu)
        assertEquals(false, important.hasFolderMenu)
        assertEquals(
            true,
            starred.copy(id = 9, role = null, canTakeMoves = true, canHoldSubfolders = true).hasFolderMenu,
        )
        assertEquals(true, starred.copy(id = 10, role = null, canChange = true).hasFolderMenu)
        assertEquals(true, folders.all { it.takesMoves })
    }

    @Test
    fun talkBackReadsTheNameAndUnreadCountOnce() {
        show()
        compose.onNodeWithContentDescription("\u2068Inbox\u2069, 3 unread").assertIsSelected()
        compose.onNodeWithContentDescription("Sent").assertExists()
        compose.onNodeWithContentDescription("\u2068Work\u2069, 1 unread").assertExists()
        // The full count is read even though the badge shows "999+".
        compose.onNodeWithContentDescription("\u2068Projects\u2069, 1500 unread").assertExists()
        // The visible label and badge are silent, so nothing is read twice.
        compose.onNodeWithText("Inbox", substring = true, useUnmergedTree = true).assertDoesNotExist()
        compose.onNodeWithText("999+", useUnmergedTree = true).assertDoesNotExist()
    }

    @Test
    fun aFolderWhoseNameShowsNothingIsAnUnnamedFolder() {
        // #2871: a JMAP mailbox named "" showed as a blank row. The core leaves the name empty; a standard folder
        // keeps its translated name.
        val res = ApplicationProvider.getApplicationContext<Application>().resources
        val unnamed = res.getString(R.string.folder_unnamed)
        val blank =
            listOf(
                FolderSummary(id = 1, displayName = "", role = FolderRole.INBOX, depth = 0u, unreadCount = 1u),
                FolderSummary(id = 5, displayName = "", role = null, depth = 0u, unreadCount = 1u),
                FolderSummary(id = 6, displayName = "   ", role = null, depth = 1u, unreadCount = 1u),
            )
        compose.setContent {
            MailcraneTheme { FolderDrawer(folders = blank, selectedFolderId = 1, onSelect = {}) }
        }
        val inbox = res.getString(R.string.folder_inbox)
        compose.onNodeWithContentDescription("\u2068$inbox\u2069, 1 unread").assertExists()
        compose.onAllNodesWithContentDescription("\u2068$unnamed\u2069, 1 unread").assertCountEquals(2)
        assertEquals(inbox, folderName(blank[0], res))
        assertEquals(unnamed, folderName(blank[1], res))
        assertEquals(unnamed, folderName(blank[2], res))
    }

    @Test
    fun blankSiblingsThatReadAlikeAreShownNumbered() {
        // #2757: the core leaves both names empty and numbers them, so the rows differ in the app's own language.
        val res = ApplicationProvider.getApplicationContext<Application>().resources
        val first =
            FolderSummary(id = 5, displayName = "", role = null, depth = 0u, unreadCount = 0u, unnamedNumber = 1u)
        val second = first.copy(id = 6, unnamedNumber = 2u)
        assertEquals("Unnamed folder 1", folderName(first, res))
        assertEquals("Unnamed folder 2", folderName(second, res))
        // A folder with a name keeps it, whatever the number.
        assertEquals("Work", folderName(first.copy(displayName = "Work"), res))
    }

    @Test
    fun nestedFoldersAreIndented() {
        show()
        val top = compose.onNodeWithContentDescription("\u2068Work\u2069, 1 unread").fetchSemanticsNode().boundsInRoot
        val nested =
            compose.onNodeWithContentDescription("\u2068Projects\u2069, 1500 unread").fetchSemanticsNode().boundsInRoot
        assertEquals(16f * compose.density.density, nested.left - top.left, 0.5f)
    }

    @Test
    fun choosingAFolderReportsIt() {
        var chosen: Long? = null
        show { chosen = it }
        compose.onNodeWithContentDescription("\u2068Work\u2069, 1 unread").performClick()
        assertEquals(3L, chosen)
    }

    /**
     * #336: the permanent pane beside the list (landscape, expanded width) with several accounts and
     * every action, in a landscape phone's height. Inbox shows under "Folders", and the rows after
     * the folders are a scroll away rather than squeezing the folders out.
     */
    @Test
    fun permanentPaneListsFoldersInALandscapeHeight() {
        val accounts = (1L..3L).map { AccountSummary(it, "user$it@example.org", "User $it") }
        compose.setContent {
            MailcraneTheme {
                // A Medium Phone in landscape: 915 x 411 dp, less the status bar.
                Row(Modifier.size(915.dp, 380.dp)) {
                    FolderDrawer(
                        folders = folders,
                        selectedFolderId = 1,
                        onSelect = {},
                        onOpenSettings = {},
                        onOpenLocalDrafts = {},
                        outboxCount = 2,
                        onOpenOutbox = {},
                        onManageFolders = {},
                        accounts = accounts,
                        currentAccountId = 1,
                        permanent = true,
                    )
                }
            }
        }
        val header = compose.onNodeWithText("Folders").fetchSemanticsNode().boundsInRoot
        val inbox = compose.onNodeWithContentDescription("\u2068Inbox\u2069, 3 unread")
        inbox.assertIsDisplayed().assertIsSelected()
        // Unclipped: a row scrolled partly under the header is clipped at the list's top, which is the header's bottom.
        val inboxNode = inbox.fetchSemanticsNode()
        assert(inboxNode.positionInRoot.y >= header.bottom) { "Inbox is under the Folders header" }
        assert(inbox.fetchSemanticsNode().boundsInRoot.height > 0f) { "Inbox has room" }
        compose.onNodeWithTag("drawer-list").performScrollToNode(hasText("Settings"))
        compose.onNodeWithText("Settings").assertIsDisplayed()
    }

    @Test
    fun breakableAddressMayBreakAfterTheAtAndBeforeEachDot() {
        assertEquals("a@\u200Bb\u200B.example\u200B.org", breakableAddress("a@b.example.org"))
        assertEquals("fixtures@\u200Bexample\u200B.org", breakableAddress("fixtures@example.org"))
    }

    @Test
    fun breakableAddressLeavesAnAddressWithoutAnAtAlone() {
        assertEquals("not.an.address", breakableAddress("not.an.address"))
        assertEquals("", breakableAddress(""))
    }

    @Test
    fun breakableAddressBreaksAfterTheLastAtOnly() {
        // A quoted local part may hold an `@` and dots of its own: they stay as they are.
        assertEquals(
            "\"a@b.c\"@\u200Bexample\u200B.org",
            breakableAddress("\"a@b.c\"@example.org"),
        )
    }

    @Test
    fun breakableAddressKeepsAnInternationalDomainWhole() {
        assertEquals("ana@\u200Bbücher\u200B.example", breakableAddress("ana@bücher.example"))
    }

    @Test
    fun talkBackReadsEachAccountsPlainAddressAndItsSignInState() {
        val long = "a.very.long.mailbox.name@subdomain.example.org"
        compose.setContent {
            MailcraneTheme {
                FolderDrawer(
                    folders = folders,
                    selectedFolderId = 1,
                    onSelect = {},
                    accounts =
                        listOf(
                            AccountSummary(1, "test@example.org", "Test"),
                            AccountSummary(2, long, "Long").copy(needsSignIn = true),
                        ),
                    currentAccountId = 1,
                )
            }
        }
        val texts =
            compose
                .onNode(hasClickAction() and hasText(long))
                .fetchSemanticsNode()
                .config[SemanticsProperties.Text]
                .map { it.text }
        assertEquals(listOf(long, "Sign in again"), texts)
        compose
            .onNode(hasClickAction() and hasText("test@example.org"))
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.Text, listOf(AnnotatedString("test@example.org"))))
        compose.onAllNodes(hasText("\u200B", substring = true), useUnmergedTree = true).assertCountEquals(0)
    }
}
