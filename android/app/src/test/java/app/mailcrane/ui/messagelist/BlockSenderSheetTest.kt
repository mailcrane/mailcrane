package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.dp
import app.mailcrane.core.BlockCandidate
import app.mailcrane.core.BlockChoice
import app.mailcrane.core.BlockedSenderKind
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

private val ANN = BlockCandidate(1, "ann@example.org", "ann@example.org", "example.org", "example.org", listOf(1L, 2L))

// A free-mail address: the core offers no domain.
private val BOB = BlockCandidate(2, "bob@example.com", "bob@example.com", null, null, listOf(3L))
private val BOOKS =
    BlockCandidate(
        1,
        "shop@xn--bcher-kva.example",
        "shop@bücher.example",
        "xn--bcher-kva.example",
        "bücher.example",
        listOf(4L),
    )

private val ONE_ACCOUNT = mapOf(1L to "me@example.net")
private val TWO_ACCOUNTS = ONE_ACCOUNT + (2L to "work@example.net")

/** #3025: the sheet that asks whom to block. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB-w411dp-h891dp")
class BlockSenderSheetTest {
    @get:Rule
    val compose = createComposeRule()

    private val chosen = mutableListOf<List<BlockChoice>>()

    private fun show(
        candidates: List<BlockCandidate>,
        accounts: Map<Long, String> = ONE_ACCOUNT,
    ) = compose.setContent {
        MailcraneTheme { BlockSenderSheetContent(candidates, accounts) { chosen += it } }
    }

    @Test
    fun oneSenderIsBlockedByAddressOrByDomain() {
        show(listOf(ANN))
        compose.onNodeWithTag(BLOCK_ADDRESS).assertHeightIsAtLeast(48.dp).performClick()
        compose.onNodeWithTag(BLOCK_DOMAIN).assertHeightIsAtLeast(48.dp).performClick()
        assertEquals(
            listOf(
                listOf(BlockChoice(1, BlockedSenderKind.ADDRESS, "ann@example.org", listOf(1L, 2L))),
                listOf(BlockChoice(1, BlockedSenderKind.DOMAIN, "example.org", listOf(1L, 2L))),
            ),
            chosen,
        )
        compose.onAllNodesWithText("Account:", substring = true).assertCountEquals(0)
    }

    @Test
    fun aFreeMailSendersDomainIsNotOfferedAndTheAccountIsNamed() {
        show(listOf(BOB), TWO_ACCOUNTS)
        compose.onAllNodesWithTag(BLOCK_DOMAIN).assertCountEquals(0)
        compose.onNodeWithText("work@example.net", substring = true).assertExists()
    }

    @Test
    fun anInternationalDomainIsAlsoSpokenAsMailCarriesIt() {
        show(listOf(BOOKS))
        compose
            .onNodeWithContentDescription("Block everyone at bücher.example, written xn--bcher-kva.example")
            .performClick()
        // The core gets its own form back, not the shown one.
        assertEquals("xn--bcher-kva.example", chosen.single().single().value)
    }

    /** A sync while the sheet is open must not swap the rows under a finger, or close it. */
    @Test
    fun theOpenSheetKeepsItsSenders() {
        var read by mutableStateOf(emptyList<BlockCandidate>())
        compose.setContent {
            MailcraneTheme {
                BlockSenderSheetContent(rememberOffered(read), ONE_ACCOUNT) { chosen += it }
            }
        }
        for (later in listOf(listOf(ANN, BOOKS), listOf(ANN), emptyList(), listOf(ANN, BOB, BOOKS))) {
            read = later
            compose.onNodeWithText("Block 2 senders").assertExists()
        }
    }

    @Test
    fun severalSendersAreBlockedTogetherEachWithItsOwnDomainChoiceKeptOverARotation() {
        val restoration = StateRestorationTester(compose)
        restoration.setContent {
            MailcraneTheme { BlockSenderSheetContent(listOf(ANN, BOB, BOOKS), TWO_ACCOUNTS) { chosen += it } }
        }
        compose.onNodeWithTag("$BLOCK_DOMAIN-ann@example.org").assertHeightIsAtLeast(48.dp).performClick()
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithTag("$BLOCK_DOMAIN-ann@example.org").assertIsOn()
        compose.onAllNodesWithTag("$BLOCK_DOMAIN-bob@example.com").assertCountEquals(0)
        compose.onNodeWithText("Block 3 senders").performScrollTo().performClick()
        assertEquals(
            listOf(
                BlockChoice(1, BlockedSenderKind.DOMAIN, "example.org", listOf(1L, 2L)),
                BlockChoice(2, BlockedSenderKind.ADDRESS, "bob@example.com", listOf(3L)),
                BlockChoice(1, BlockedSenderKind.ADDRESS, "shop@xn--bcher-kva.example", listOf(4L)),
            ),
            chosen.single(),
        )
    }
}
