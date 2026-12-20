package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertContentDescriptionEquals
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.style.TextOverflow
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.Priority
import app.mailcrane.core.ReceiptRequest
import app.mailcrane.ui.text.ltrIsolate
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #264: the reader's read receipt banner, with Send and Don't send. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
// #2572: a phone-sized screen; on Robolectric's default 320x470 dp the taller card's buttons sit at the bottom
// edge and taps miss them.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB-w411dp-h891dp")
class ReadReceiptBannerTest {
    @get:Rule
    val compose = createComposeRule()

    private val app = ApplicationProvider.getApplicationContext<Application>()

    private fun message(request: ReceiptRequest?) =
        MessageDetail(
            priority = Priority.NORMAL,
            id = 41,
            folderId = 7,
            accountId = 3,
            from = MessageAddress("Ana", "ana@example.org"),
            to = listOf(MessageAddress("Me", "me@example.org")),
            cc = emptyList(),
            date = 1_764_700_000,
            subject = "Minutes",
            isSeen = true,
            isFlagged = false,
            body = MessageBody.Plain("See attached."),
            attachments = emptyList(),
            receiptRequest = request,
        )

    private val asking = message(ReceiptRequest(sendTo = "receipts@example.org"))

    private fun show(
        m: MessageDetail,
        receipt: ReceiptAnswering?,
    ) = compose.setContent {
        MailcraneTheme {
            MessageContent(
                state = MessageState.Ready(m, remoteAllowed = false),
                onBack = {},
                onRetry = {},
                onLoadRemoteImages = {},
                inlinePart = { null },
                onOpenLink = {},
                receipt = receipt,
            )
        }
    }

    @Test
    fun theBannerNamesWhereTheReceiptGoesAndSendIsTappedOnce() {
        val taps = mutableListOf<String>()
        var waiting by mutableStateOf(false)
        compose.setContent {
            MailcraneTheme {
                MessageContent(
                    state = MessageState.Ready(asking, remoteAllowed = false),
                    onBack = {},
                    onRetry = {},
                    onLoadRemoteImages = {},
                    inlinePart = { null },
                    onOpenLink = {},
                    receipt =
                        ReceiptAnswering(
                            waiting = waiting,
                            onSend = {
                                taps += "send"
                                waiting = true
                            },
                            onDecline = { taps += "decline" },
                        ),
                )
            }
        }
        compose.onNodeWithText(app.getString(R.string.receipt_title)).assertExists()
        // #2572: the address on its own line, all of it read out even when the line cuts it.
        val to = app.getString(R.string.receipt_to, ltrIsolate("receipts@example.org"))
        compose.onNodeWithTag(RECEIPT_TO).assertTextEquals(to).assertContentDescriptionEquals(to)
        val send = compose.onNodeWithText(app.getString(R.string.receipt_send))
        send.assertIsEnabled().performClick()
        compose.waitForIdle()
        // While it's being queued, both wait: a second tap sends nothing.
        send.assertIsNotEnabled()
        compose.onNodeWithText(app.getString(R.string.receipt_decline)).assertIsNotEnabled()
        assertEquals(listOf("send"), taps)
    }

    /** #2572: a long address stays on one line, cut in the middle, and TalkBack still reads all of it. */
    @Test
    fun aLongAddressStaysOnOneLine() {
        val long = "read-receipts-for-the-quarterly-planning-group@departments.example.org"
        show(
            message(ReceiptRequest(sendTo = long)),
            ReceiptAnswering(waiting = false, onSend = {}, onDecline = {}),
        )
        val to = app.getString(R.string.receipt_to, ltrIsolate(long))
        val lines = mutableListOf<TextLayoutResult>()
        compose
            .onNodeWithTag(RECEIPT_TO)
            .assertContentDescriptionEquals(to)
            .performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(lines) }
        assertEquals(1, lines.single().lineCount)
        // Robolectric's default graphics don't measure text, so a long address always fits here and is shown
        // whole; where it's cut is [cutLocalPart]'s, tested below with a width it's given.
        assertEquals(TextOverflow.Clip, lines.single().layoutInput.overflow)
        compose.onNodeWithTag(RECEIPT_TO).assertTextEquals(to)
    }

    /** #2572 review: only the middle of the local part is ever cut; the domain a receipt goes to stays whole. */
    @Test
    fun aCutAddressKeepsItsWholeDomain() {
        val long = "read-receipts-for-the-planning-group@departments.example.org"
        val domain = "@departments.example.org"
        for (room in listOf(40, 30, domain.length + 3, domain.length + 1)) {
            val cut = cutLocalPart(long) { it.length <= room }!!
            assertTrue(cut, cut.endsWith(domain))
            if (room > domain.length + 1) assertTrue(cut, cut.startsWith("r"))
            assertTrue(cut, "…" in cut)
            assertTrue(cut, cut.length <= room)
            // As much of the address as fits: one character more doesn't.
            assertTrue(cut, cut.length >= room - 1)
        }
        assertEquals(long, cutLocalPart(long) { true })
        // Not even "…@domain" fits: null, and the card wraps the whole address rather than cut its domain.
        assertNull(cutLocalPart(long) { it.length <= domain.length })
        assertNull(cutLocalPart("no-at-sign-at-all") { it.length < 10 })
        // A surrogate pair is kept or cut whole, never split.
        val emoji = "\uD83D\uDCE7".repeat(20) + "@example.org"
        for (room in 14..40) {
            val cut = cutLocalPart(emoji) { it.length <= room } ?: continue
            assertTrue(cut, cut.endsWith("@example.org"))
            assertTrue(cut, cut.codePoints().noneMatch { Character.isSurrogate(it.toChar()) })
        }
    }

    @Test
    fun dontSendIsOffered() {
        val taps = mutableListOf<String>()
        show(asking, ReceiptAnswering(waiting = false, onSend = { taps += "send" }, onDecline = { taps += "decline" }))
        compose.onNodeWithText(app.getString(R.string.receipt_decline)).performClick()
        assertEquals(listOf("decline"), taps)
    }

    @Test
    fun noBannerWhenTheSenderAskedForNone() {
        show(message(null), ReceiptAnswering(waiting = false, onSend = {}, onDecline = {}))
        compose.onNodeWithTag(RECEIPT_BANNER).assertDoesNotExist()
    }

    @Test
    fun noBannerOnceAnsweredOrWhereTheReaderDoesntAnswer() {
        // The screen passes no answering once Send or Don't send is done, as a conversation's card always does.
        show(asking, null)
        compose.onNodeWithTag(RECEIPT_BANNER).assertDoesNotExist()
    }
}
