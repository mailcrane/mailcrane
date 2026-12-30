package app.mailcrane.ui.conversation

import android.app.Application
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.net.Uri
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.ui.compose.ComposePrefill
import app.mailcrane.ui.message.MessageEffect
import app.mailcrane.ui.message.OneClickOutcome
import app.mailcrane.ui.message.SaveRefusal
import app.mailcrane.ui.message.followLink
import app.mailcrane.ui.message.unsubscribeNoticeText
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * #2359: a mail link in a conversation card does what it does in the full reader (#1341). A valid one opens Compose,
 * prefilled, from the card's own message's account; a refused one says so; web links still open the browser, and
 * any other scheme does nothing. The expected values are this test's own literals.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ConversationMailLinkTest {
    private val app = ApplicationProvider.getApplicationContext<Application>()

    /** What a card did with [effect]: what Compose was asked to open, the snackbar shown, the activity started. */
    private data class Outcome(
        val composed: List<ComposePrefill>,
        val snackbar: String?,
        val started: Intent?,
    )

    private fun TestScope.cardDoes(
        effect: MessageEffect,
        accountId: Long? = 7,
        context: Context = app,
        notifyAttachment: (Int) -> Unit = { error("no attachment notice expected") },
    ): Outcome =
        act { composeTo, notify ->
            cardEffect(effect, accountId, context, app.resources, notify, notifyAttachment, composeTo)
        }

    private fun TestScope.readerDoes(
        url: String,
        accountId: Long? = 7,
    ): Outcome =
        act { composeTo, notify ->
            followLink(
                url,
                accountId,
                app,
                composeTo,
                cantOpen = { notify(app.resources.getString(R.string.link_cant_open)) },
            ) {
                notify(app.resources.getString(R.string.share_link_refused))
            }
        }

    // Notices are collected through a plain callback, not a SnackbarHostState: its state written outside a
    // composition left a later class's Compose test (SystemBarsTest) waiting for a recomposition that never came.
    private fun TestScope.act(handle: suspend ((ComposePrefill) -> Unit, suspend (String) -> Unit) -> Unit): Outcome {
        val composed = mutableListOf<ComposePrefill>()
        val notices = mutableListOf<String>()
        val job = launch { handle({ composed += it }, { notices += it }) }
        runCurrent()
        assertTrue("the effect finished", job.isCompleted)
        assertTrue("at most one notice", notices.size <= 1)
        return Outcome(composed, notices.singleOrNull(), shadowOf(app).nextStartedActivity)
    }

    @Test
    fun aMailLinkOpensComposePrefilledFromTheCardsAccount() =
        runTest {
            val outcome = cardDoes(MessageEffect.OpenLink("mailto:someone@example.com?subject=Hi"), accountId = 7)
            val prefill = outcome.composed.single()
            assertEquals("someone@example.com", prefill.to)
            assertEquals("Hi", prefill.subject)
            assertEquals(7L, prefill.accountId)
            assertNull(outcome.snackbar)
            assertNull("nothing leaves Mailcrane", outcome.started)
        }

    @Test
    fun eachCardUsesItsOwnMessagesAccount() =
        runTest {
            val link = MessageEffect.OpenLink("mailto:someone@example.com")
            assertEquals(3L, cardDoes(link, accountId = 3).composed.single().accountId)
            assertEquals(9L, cardDoes(link, accountId = 9).composed.single().accountId)
        }

    /** #2958 review: a save's result goes to the conversation, which shows it though the card scrolls away. */
    @Test
    fun aSavesResultIsTheConversationsToShow() =
        runTest {
            val posted = mutableListOf<Int>()
            val saved = cardDoes(MessageEffect.AttachmentSaved) { posted += it }
            val failed = cardDoes(MessageEffect.AttachmentNotSaved(SaveRefusal.FAILED)) { posted += it }
            assertEquals(listOf(R.string.attachment_saved, R.string.attachment_cant_save), posted)
            assertNull("not the card's snackbar", saved.snackbar ?: failed.snackbar)
        }

    // A loaded message whose folder is gone has account 0: the card's own account stands in (#2370 review).
    @Test
    fun aCardFallsBackToItsSummarysAccount() {
        assertEquals(6L, cardAccount(detail = 6, summary = 4))
        assertEquals(4L, cardAccount(detail = 0, summary = 4))
        assertEquals(4L, cardAccount(detail = null, summary = 4))
        assertEquals(4L, cardAccount(detail = -1, summary = 4))
    }

    @Test
    fun anUnknownAccountLeavesComposeOnItsDefault() =
        runTest {
            val link = MessageEffect.OpenLink("mailto:someone@example.com")
            assertNull(cardDoes(link, accountId = 0).composed.single().accountId)
            assertNull(cardDoes(link, accountId = null).composed.single().accountId)
        }

    @Test
    fun anUpperCaseMailLinkIsAMailLinkToo() =
        runTest {
            assertEquals(
                "someone@example.com",
                cardDoes(MessageEffect.OpenLink("MAILTO:someone@example.com")).composed.single().to,
            )
        }

    @Test
    fun aRefusedMailLinkSaysSoAndOpensNothing() =
        runTest {
            val tooMany = (1..101).joinToString(",") { "r$it@example.org" }
            val outcome = cardDoes(MessageEffect.OpenLink("mailto:$tooMany"))
            assertTrue(outcome.composed.isEmpty())
            assertEquals(app.getString(R.string.share_link_refused), outcome.snackbar)
            assertNull(outcome.started)
        }

    @Test
    fun aMailLinkNeverAttachesALocalFile() =
        runTest {
            val outcome =
                cardDoes(MessageEffect.OpenLink("mailto:a@example.com?attach=file:///data/x&attachment=file:///data/y"))
            assertTrue(outcome.composed.all { it.attachments.isEmpty() })
        }

    @Test
    fun aWebLinkStillOpensTheBrowser() =
        runTest {
            val outcome = cardDoes(MessageEffect.OpenLink("https://example.com/a"))
            assertEquals(Intent.ACTION_VIEW, outcome.started?.action)
            assertEquals(Uri.parse("https://example.com/a"), outcome.started?.data)
            assertTrue(outcome.composed.isEmpty())
        }

    @Test
    fun aWebLinkTheSystemRefusesSaysSoInsteadOfCrashing() =
        runTest {
            // #3127: the binder refuses an intent too large for it, and the platform rethrows a RuntimeException.
            val refusing =
                object : ContextWrapper(app) {
                    override fun startActivity(intent: Intent?): Unit = throw RuntimeException("binder")
                }
            val outcome = cardDoes(MessageEffect.OpenLink("https://example.com/a"), context = refusing)
            assertEquals(app.getString(R.string.link_cant_open), outcome.snackbar)
        }

    @Test
    fun aWebLinkOverTheCapIsNeverOpenedAndSaysSo() =
        runTest {
            val outcome = cardDoes(MessageEffect.OpenLink("https://example.com/" + "a".repeat(600_000)))
            assertNull(outcome.started)
            assertEquals(app.getString(R.string.link_cant_open), outcome.snackbar)
            assertEquals(outcome, readerDoes("https://example.com/" + "a".repeat(600_000)))
        }

    @Test
    fun anyOtherSchemeDoesNothing() =
        runTest {
            for (url in listOf("javascript:alert(1)", "intent://x#Intent;end", "tel:+441234567890")) {
                assertEquals(url, Outcome(emptyList(), null, null), cardDoes(MessageEffect.OpenLink(url)))
            }
        }

    @Test
    fun aCardFollowsALinkAsTheReaderDoes() =
        runTest {
            val tooMany = (1..101).joinToString(",") { "r$it@example.org" }
            val urls =
                listOf(
                    "mailto:someone@example.com?subject=Hi&cc=c@example.org&body=line%0Aone",
                    "mailto:?subject=x",
                    "mailto:%C3%A9l%C3%A8ve@example.org",
                    "mailto:$tooMany",
                    "https://example.com",
                    "http://example.com",
                    "javascript:alert(1)",
                )
            for (url in urls) {
                val card = cardDoes(MessageEffect.OpenLink(url))
                val reader = readerDoes(url)
                assertEquals(url, reader.composed, card.composed)
                assertEquals(url, reader.snackbar, card.snackbar)
                assertEquals(url, reader.started?.data, card.started?.data)
            }
        }

    @Test
    fun aCardsOtherNoticesStillShow() =
        runTest {
            assertEquals(
                app.getString(R.string.attachment_cant_open),
                cardDoes(MessageEffect.AttachmentCantOpen).snackbar,
            )
            assertEquals(
                app.getString(R.string.unsubscribe_done),
                cardDoes(MessageEffect.Unsubscribed(OneClickOutcome.Confirmed)).snackbar,
            )
            // #3161: a redirect says the request went but wasn't confirmed, and points to the other way left.
            assertEquals(
                "Unsubscribe request sent. The sender didn't confirm it. Tap Unsubscribe to try another way.",
                cardDoes(MessageEffect.Unsubscribed(OneClickOutcome.Redirected, hasOtherWay = true)).snackbar,
            )
        }

    /**
     * #3161: what each one-click outcome says, shared by the reader and the cards. No connection and no answer
     * point to trying again while one-click is kept, and to the other way once it is dropped (#3181 review); every
     * other outcome adds the other way only when there is one, and asks for no tap when there isn't.
     */
    @Test
    fun eachOneClickOutcomeIsSaidPlainly() {
        val res = app.resources
        val another = " Tap Unsubscribe to try another way."
        val cases =
            listOf(
                Triple(OneClickOutcome.Confirmed, true, "Unsubscribed"),
                Triple(
                    OneClickOutcome.Network,
                    false,
                    "Couldn't reach the sender's server. Check your connection and try again.",
                ),
                Triple(OneClickOutcome.Network, true, "Couldn't reach the sender's server.$another"),
                Triple(OneClickOutcome.Timeout, false, "The sender's server didn't answer in time. Try again later."),
                Triple(OneClickOutcome.Timeout, true, "The sender's server didn't answer in time.$another"),
                Triple(
                    OneClickOutcome.Certificate,
                    true,
                    "The sender's server isn't secure, so Mailcrane didn't send the request.$another",
                ),
                Triple(OneClickOutcome.Refused(404), false, "The sender says this unsubscribe link no longer works."),
                Triple(
                    OneClickOutcome.Refused(410),
                    true,
                    "The sender says this unsubscribe link no longer works.$another",
                ),
                Triple(OneClickOutcome.Refused(500), false, "The sender's server refused the request (error 500)."),
                // #3181 review: no button is left, so no tap is asked for; with one, the suffix names it.
                Triple(OneClickOutcome.Redirected, false, "Unsubscribe request sent. The sender didn't confirm it."),
                Triple(
                    OneClickOutcome.Redirected,
                    true,
                    "Unsubscribe request sent. The sender didn't confirm it.$another",
                ),
            )
        for ((outcome, otherWay, text) in cases) {
            assertEquals("$outcome", text, res.unsubscribeNoticeText(outcome, otherWay))
        }
    }
}
