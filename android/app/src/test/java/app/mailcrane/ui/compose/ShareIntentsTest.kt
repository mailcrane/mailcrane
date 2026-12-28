package app.mailcrane.ui.compose

import android.app.Application
import android.content.ClipData
import android.content.ComponentName
import android.content.Intent
import android.content.pm.ActivityInfo
import android.net.Uri
import android.os.Bundle
import android.os.Parcel
import android.text.SpannableString
import android.text.style.StyleSpan
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #1341: a share or a mail link from another app fills Compose in, and only that. The expected values are written
 * from RFC 6068 (§2 and the §6 examples) and the issue's spec, not from the code.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which this test doesn't need.
@Config(sdk = [35], application = Application::class)
class ShareIntentsTest {
    @get:Rule
    val compose = createComposeRule()

    private val app = ApplicationProvider.getApplicationContext<Application>()

    // QA of #1953, row 10: a share while a message is being written must reach the running app's onNewIntent
    // (which waits for Compose to close), not start a second MainActivity over it or in the sharing app's task.
    @Test
    fun aShareReachesTheRunningAppNotASecondCopy() {
        val info = app.packageManager.getActivityInfo(ComponentName(app.packageName, "app.mailcrane.MainActivity"), 0)
        assertEquals(ActivityInfo.LAUNCH_SINGLE_TASK, info.launchMode)
    }

    private fun prefill(raw: String): ComposePrefill = (parseMailto(raw) as MailtoResult.Prefill).prefill

    // RFC 6068 §6.1 examples.

    @Test
    fun theRfcExamplesGiveTheirFields() {
        assertEquals(
            ComposePrefill(to = "infobot@example.com", subject = "current-issue", signature = true),
            prefill("mailto:infobot@example.com?subject=current-issue"),
        )
        assertEquals(
            ComposePrefill(to = "joe@example.com", cc = listOf("bob@example.com"), body = "hello", signature = true),
            prefill("mailto:?to=joe@example.com&cc=bob@example.com&body=hello"),
        )
        // §6.1: "%25" is a percent sign in the local part.
        assertEquals(
            ComposePrefill(to = "gorby%kremvax@example.com", signature = true),
            prefill("mailto:gorby%25kremvax@example.com"),
        )
        // §6.1: the address list and repeated "to" add up.
        assertEquals(
            "a@example.org, b@example.org, c@example.org",
            prefill("mailto:a@example.org,b@example.org?to=c@example.org").to,
        )
    }

    @Test
    fun fieldNamesIgnoreCaseAndEveryOtherFieldIsIgnored() {
        val read =
            prefill(
                "mailto:a@example.org?CC=c@example.org&Bcc=b@example.org&SUBJECT=Hi&Body=text" +
                    "&from=x@example.net&in-reply-to=%3Cid@example.net%3E&references=r&attach=file:///sdcard/x" +
                    "&attachment=content://app.mailcrane.debug.files/x&x-mailer=evil&reply-to=y@example.net",
            )
        assertEquals(
            ComposePrefill(
                to = "a@example.org",
                cc = listOf("c@example.org"),
                bcc = listOf("b@example.org"),
                subject = "Hi",
                body = "text",
                signature = true,
            ),
            read,
        )
        // A link can never attach a file.
        assertEquals(emptyList<String>(), read.attachments)
    }

    @Test
    fun aPlusIsAPlusAPairWithNoEqualsIsSkippedAndAFragmentIsDropped() {
        assertEquals("a+b", prefill("mailto:?subject=a+b").subject)
        val read = prefill("mailto:a@example.org?subject&body=x#fragment")
        assertEquals("", read.subject)
        assertEquals("x", read.body)
        assertEquals(ComposePrefill(to = "", signature = true), prefill("mailto:"))
    }

    @Test
    fun theLastSubjectAndBodyWinAndRepeatsAreCheap() {
        val link = "mailto:?" + "subject=a&body=a&".repeat(3_500) + "subject=b&body=c"
        assertTrue(link.length < MAX_MAILTO_CHARS)
        val started = System.nanoTime()
        val read = prefill(link)
        assertEquals("b", read.subject)
        assertEquals("c", read.body)
        // Linear: thousands of pairs take far less than a second.
        assertTrue((System.nanoTime() - started) < 2_000_000_000L)
    }

    @Test
    fun aLinkOverSixtyFourKibibytesIsRefusedWhole() {
        val head = "mailto:a@example.org?body="
        val atLimit = head + "x".repeat(MAX_MAILTO_CHARS - head.length)
        assertTrue(parseMailto(atLimit) is MailtoResult.Prefill)
        assertEquals(MailtoResult.Refused, parseMailto(atLimit + "x"))
    }

    @Test
    fun moreThanAHundredRecipientsAcrossToCcAndBccAreRefused() {
        fun list(
            n: Int,
            prefix: String,
        ) = (1..n).joinToString(",") { "$prefix$it@example.org" }
        val hundred = "mailto:${list(40, "t")}?cc=${list(30, "c")}&bcc=${list(30, "b")}"
        val read = prefill(hundred)
        assertEquals(40, read.to.split(", ").size)
        assertEquals(30, read.cc.size)
        assertEquals(30, read.bcc.size)
        assertEquals(MailtoResult.Refused, parseMailto("$hundred,x@example.org"))
        // Repeated fields count too.
        assertEquals(
            MailtoResult.Refused,
            parseMailto("mailto:?" + (1..101).joinToString("&") { "to=t$it@example.org" }),
        )
    }

    @Test
    fun encodedCommasAndSemicolonsSplitAddressesBeforeTheyAreCounted() {
        // #1341 review: "%2C" packed many addresses into one counted value that Compose split into many chips.
        val packed = (1..101).joinToString("%2C") { "c$it@example.org" }
        assertEquals(MailtoResult.Refused, parseMailto("mailto:?cc=$packed"))
        val read = prefill("mailto:a@example.org%2Cb@example.org?cc=c@example.org%3Bd@example.org")
        assertEquals("a@example.org, b@example.org", read.to)
        assertEquals(listOf("c@example.org", "d@example.org"), read.cc)
    }

    @Test
    fun theSubjectAndBodyAreCutAndAnAddressTooLongIsDropped() {
        val read = prefill("mailto:?subject=${"s".repeat(1_500)}&body=${"b".repeat(MAX_SHARED_BODY + 1)}")
        assertEquals("s".repeat(1_000), read.subject)
        assertEquals("b".repeat(50_000), read.body)
        assertTrue(read.textCut)
        val exact = prefill("mailto:?body=${"b".repeat(MAX_SHARED_BODY)}")
        assertEquals(50_000, exact.body.length)
        assertFalse(exact.textCut)
        // RFC 5321: 64 + "@" + 255 = 320 at most.
        val longest = "a".repeat(320 - "@example.org".length) + "@example.org"
        assertEquals(longest, prefill("mailto:$longest").to)
        assertEquals("ok@example.org", prefill("mailto:a$longest,ok@example.org").to)
    }

    @Test
    fun aCutNeverSplitsASurrogatePair() {
        val read = prefill("mailto:?subject=${"a".repeat(999)}%F0%9F%98%80")
        assertEquals("a".repeat(999), read.subject)
    }

    @Test
    fun aLineBreakNeverBecomesAHeader() {
        val subject = prefill("mailto:a@example.org?subject=Hi%0D%0ABcc:%20evil@example.net")
        assertEquals("Hi  Bcc: evil@example.net", subject.subject)
        assertEquals(emptyList<String>(), subject.bcc)
        // One address, which the core's parse shows as an invalid chip: never a hidden Bcc.
        val to = prefill("mailto:?to=a@example.org%0D%0ABcc:x@example.net")
        assertEquals("a@example.org  Bcc:x@example.net", to.to)
        assertEquals(emptyList<String>(), to.bcc)
        assertEquals("a b", prefill("mailto:?subject=a%00b").subject)
    }

    @Test
    fun theBodyIsPlainTextWithLineFeeds() {
        assertEquals(
            "line1\nline2\nline3end\n<script>x</script>",
            prefill("mailto:?body=line1%0D%0Aline2%0Dline3%00end%0A%3Cscript%3Ex%3C/script%3E").body,
        )
    }

    @Test
    fun aBadEscapeStaysTextAndBrokenUtf8IsAReplacementCharacter() {
        assertEquals("100%", prefill("mailto:?subject=100%").subject)
        assertEquals("%G1", prefill("mailto:?subject=%G1").subject)
        assertEquals("a%2", prefill("mailto:?subject=a%2").subject)
        val cut = prefill("mailto:?subject=x%E2%82").subject
        assertTrue(cut.startsWith("x"))
        assertTrue('�' in cut)
        assertFalse("%E2" in cut)
    }

    @Test
    fun nonAsciiIsDecodedAsUtf8() {
        val read = prefill("mailto:%C3%A9l%C3%A8ve@example.org?subject=%E2%9C%93")
        assertEquals("élève@example.org", read.to)
        assertEquals("✓", read.subject)
    }

    // Intents.

    @Test
    fun aTextShareFillsTheSubjectAndBodyWithAnEmptyTo() {
        val intent =
            Intent(Intent.ACTION_SEND)
                .setType("text/plain")
                .putExtra(Intent.EXTRA_TEXT, "hello")
                .putExtra(Intent.EXTRA_SUBJECT, "Hi")
        assertEquals(
            ShareRequest.Open(ComposePrefill(to = "", subject = "Hi", body = "hello", signature = true)),
            shareRequestOf(intent),
        )
    }

    // #2564: text another app shares goes to the core through UniFFI, whose UTF-8 encoder throws on a lone
    // surrogate; each one is shown as U+FFFD instead, in every field, and a pair is kept.
    @Test
    fun aLoneSurrogateInAShareBecomesAReplacementCharacter() {
        val intent =
            Intent(Intent.ACTION_SEND)
                .setType("text/plain")
                .putExtra(Intent.EXTRA_TEXT, "hi \uD83D\uDE00 \uD800")
                .putExtra(Intent.EXTRA_SUBJECT, "a\uDC00b")
                .putExtra(Intent.EXTRA_EMAIL, arrayOf("x\uD800@example.org"))
        val prefill = (shareRequestOf(intent) as ShareRequest.Open).prefill
        assertEquals("hi \uD83D\uDE00 \uFFFD", prefill.body)
        assertEquals("a\uFFFDb", prefill.subject)
        assertEquals("x\uFFFD@example.org", prefill.to)
        val link = shareRequestOf(Intent(Intent.ACTION_SENDTO, Uri.parse("mailto:y\uDC00@example.org?subject=s\uD800")))
        val linked = (link as ShareRequest.Open).prefill
        assertEquals("y\uFFFD@example.org", linked.to)
        assertEquals("s\uFFFD", linked.subject)
    }

    @Test
    fun aShareRemembersWhetherItGrantedItsFiles() {
        // #1341 review: a share that didn't grant its links has none of them read.
        val one = Uri.parse("content://org.example.files/one.pdf")
        val plain = shareRequestOf(Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, one)) as ShareRequest.Open
        assertFalse(plain.prefill.filesGranted)
        val granted =
            shareRequestOf(
                Intent(Intent.ACTION_SEND)
                    .putExtra(Intent.EXTRA_STREAM, one)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    .apply { clipData = ClipData.newRawUri("", one) },
            ) as ShareRequest.Open
        assertTrue(granted.prefill.filesGranted)
        // The flag grants only the ClipData's links: a stream the sender left out of it was never checked.
        val other =
            shareRequestOf(
                Intent(Intent.ACTION_SEND)
                    .putExtra(Intent.EXTRA_STREAM, one)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    .apply { clipData = ClipData.newPlainText("", "hello") },
            ) as ShareRequest.Open
        assertFalse(other.prefill.filesGranted)
    }

    @Test
    fun anOpenQuoteInOneExtraDoesNotSwallowTheAddressesAfterIt() {
        // #1341 review: joined into To, an open quote ran over every address after it.
        val intent =
            Intent(Intent.ACTION_SEND)
                .putExtra(Intent.EXTRA_EMAIL, arrayOf("\"Bob", "a@example.org", "<b@example.org"))
        assertEquals("a@example.org", (shareRequestOf(intent) as ShareRequest.Open).prefill.to)
    }

    @Test
    fun aQuotedDisplayNameInTheExtrasKeepsItsComma() {
        // #1341 review: "Doe, John" was split into two broken chips.
        val intent =
            Intent(Intent.ACTION_SEND)
                .putExtra(Intent.EXTRA_EMAIL, arrayOf("\"Doe, John\" <j@example.org>; b@example.org"))
                .putExtra(Intent.EXTRA_CC, "\"Roe; \\\"Ann\\\"\" <a@example.org>, c@example.org")
        val read = (shareRequestOf(intent) as ShareRequest.Open).prefill
        assertEquals("\"Doe, John\" <j@example.org>, b@example.org", read.to)
        assertEquals(listOf("\"Roe; \\\"Ann\\\"\" <a@example.org>", "c@example.org"), read.cc)
    }

    @Test
    fun onlySharesAndMailLinksAreRead() {
        assertNull(shareRequestOf(null))
        assertNull(shareRequestOf(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)))
        assertNull(shareRequestOf(Intent(Intent.ACTION_VIEW, Uri.parse("https://example.org/"))))
        assertNull(shareRequestOf(Intent(Intent.ACTION_SENDTO, Uri.parse("sms:123"))))
        assertNull(shareRequestOf(Intent(Intent.ACTION_SENDTO)))
        // A widget's open request isn't a share.
        assertNull(shareRequestOf(Intent(app, Any::class.java).putExtra("app.mailcrane.extra.ACCOUNT_ID", 1L)))
    }

    @Test
    fun aMailLinkOpensWithItsFieldsFromSendToAndView() {
        val expected = ShareRequest.Open(ComposePrefill(to = "test@example.org", subject = "Hi", signature = true))
        val link = Uri.parse("mailto:test@example.org?subject=Hi")
        assertEquals(expected, shareRequestOf(Intent(Intent.ACTION_SENDTO, link)))
        assertEquals(
            expected,
            shareRequestOf(Intent(Intent.ACTION_VIEW, link).addCategory(Intent.CATEGORY_BROWSABLE)),
        )
        assertEquals(
            ShareRequest.Refused,
            shareRequestOf(Intent(Intent.ACTION_VIEW, Uri.parse("mailto:?body=" + "x".repeat(70_000)))),
        )
    }

    @Test
    fun aLinkAndExtrasTogetherAreMerged() {
        val intent =
            Intent(
                Intent.ACTION_SENDTO,
                Uri.parse("mailto:a@example.org?subject=Link&body=from%20link&cc=l@example.org"),
            ).putExtra(Intent.EXTRA_EMAIL, arrayOf("x@example.org", "y@example.org"))
                .putExtra(Intent.EXTRA_CC, "c@example.org")
                .putExtra(Intent.EXTRA_BCC, arrayOf("b@example.org"))
                .putExtra(Intent.EXTRA_SUBJECT, "Extra")
        assertEquals(
            ShareRequest.Open(
                ComposePrefill(
                    to = "a@example.org, x@example.org, y@example.org",
                    cc = listOf("l@example.org", "c@example.org"),
                    bcc = listOf("b@example.org"),
                    subject = "Extra",
                    // No EXTRA_TEXT: the link's body stays.
                    body = "from link",
                    signature = true,
                ),
            ),
            shareRequestOf(intent),
        )
    }

    @Test
    fun styledTextIsTakenAsPlainTextAndCutWhenTooLong() {
        val styled = SpannableString("bold").apply { setSpan(StyleSpan(1), 0, 4, 0) }
        val read = shareRequestOf(Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_TEXT, styled)) as ShareRequest.Open
        assertEquals("bold", read.prefill.body)
        val long =
            shareRequestOf(
                Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_TEXT, "x\r\n" + "y".repeat(MAX_SHARED_BODY)),
            ) as ShareRequest.Open
        assertEquals(MAX_SHARED_BODY, long.prefill.body.length)
        assertTrue(long.prefill.body.startsWith("x\ny"))
        assertTrue(long.prefill.textCut)
    }

    @Test
    fun extrasOfTheWrongTypeAreSkippedAndTheRestOpens() {
        val intent =
            Intent(Intent.ACTION_SEND)
                .putExtra(Intent.EXTRA_EMAIL, 42)
                .putExtra(Intent.EXTRA_STREAM, "content://org.example.files/x")
                .putExtra(Intent.EXTRA_SUBJECT, "Still here")
        assertEquals(
            ShareRequest.Open(ComposePrefill(to = "", subject = "Still here", signature = true)),
            shareRequestOf(intent),
        )
        assertEquals(
            ShareRequest.Open(ComposePrefill(to = "", signature = true)),
            shareRequestOf(
                Intent(Intent.ACTION_SEND_MULTIPLE).putExtra(Intent.EXTRA_STREAM, Uri.parse("content://x/y")),
            ),
        )
    }

    @Test
    fun tooManyRecipientsInExtrasAreRefused() {
        val many = Array(101) { "r$it@example.org" }
        assertEquals(
            ShareRequest.Refused,
            shareRequestOf(Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_EMAIL, many)),
        )
        val hundred = shareRequestOf(Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_EMAIL, many.copyOf(100)))
        assertTrue(hundred is ShareRequest.Open)
    }

    @Test
    fun sharedFilesAreKeptAsLinksForSendAndSendMultipleOnly() {
        val one = Uri.parse("content://org.example.files/one.pdf")
        val two = Uri.parse("content://org.example.files/two.pdf")
        val single = shareRequestOf(Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, one)) as ShareRequest.Open
        assertEquals(listOf(one.toString()), single.prefill.attachments)
        val multiple =
            shareRequestOf(
                Intent(
                    Intent.ACTION_SEND_MULTIPLE,
                ).putParcelableArrayListExtra(Intent.EXTRA_STREAM, arrayListOf(one, two)),
            ) as ShareRequest.Open
        assertEquals(listOf(one.toString(), two.toString()), multiple.prefill.attachments)
        val empty =
            shareRequestOf(
                Intent(
                    Intent.ACTION_SEND_MULTIPLE,
                ).putParcelableArrayListExtra(Intent.EXTRA_STREAM, arrayListOf<Uri>()),
            )
        assertEquals(ShareRequest.Open(ComposePrefill(to = "", signature = true)), empty)
        // A mail link never attaches a file, even with a stream extra.
        val link =
            shareRequestOf(
                Intent(Intent.ACTION_SENDTO, Uri.parse("mailto:a@example.org")).putExtra(Intent.EXTRA_STREAM, one),
            ) as ShareRequest.Open
        assertEquals(emptyList<String>(), link.prefill.attachments)
    }

    @Test
    fun sharedFileLinksAreBoundedForTheSavedState() {
        val uris = ArrayList((1..150).map { Uri.parse("content://org.example.files/$it") })
        uris.add(0, Uri.parse("content://org.example.files/" + "x".repeat(MAX_SHARED_URI_CHARS)))
        val read =
            shareRequestOf(Intent(Intent.ACTION_SEND_MULTIPLE).putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris))
                as ShareRequest.Open
        assertEquals(MAX_KEPT_SHARED_URIS, read.prefill.attachments.size)
        assertEquals("content://org.example.files/1", read.prefill.attachments.first())
    }

    @Test
    fun linksLeftOutAreCounted() {
        // #1956: 60 short links keep 51 and drop 9; a link of exactly 1,024 characters is kept, 1,025 is dropped.
        fun read(uris: List<Uri>) =
            sharedUris(
                Intent(Intent.ACTION_SEND_MULTIPLE).putParcelableArrayListExtra(Intent.EXTRA_STREAM, ArrayList(uris)),
                multiple = true,
            )
        val sixty = read((1..60).map { Uri.parse("content://org.example.files/$it") })
        assertEquals(MAX_KEPT_SHARED_URIS, sixty.kept.size)
        assertEquals(9, sixty.dropped)
        val prefix = "content://org.example.files/"
        val edge = read(listOf(Uri.parse(prefix + "a".repeat(MAX_SHARED_URI_CHARS - prefix.length))))
        assertEquals(1, edge.kept.size)
        assertEquals(0, edge.dropped)
        val long = Uri.parse(prefix + "a".repeat(MAX_SHARED_URI_CHARS - prefix.length + 1))
        val three = read(listOf(Uri.parse(prefix + "1"), long, Uri.parse(prefix + "2")))
        assertEquals(listOf(prefix + "1", prefix + "2"), three.kept)
        assertEquals(1, three.dropped)
        // A single share with one over-long link drops it.
        val single =
            sharedUris(Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, long), multiple = false)
        assertEquals(SharedUris(emptyList(), 1), single)
        // None dropped: nothing to tell.
        assertEquals(0, read((1..3).map { Uri.parse("$prefix$it") }).dropped)
    }

    @Test
    fun theDroppedCountReachesThePrefillAndSurvivesRecreation() {
        val uris = ArrayList((1..60).map { Uri.parse("content://org.example.files/$it") })
        val read =
            shareRequestOf(Intent(Intent.ACTION_SEND_MULTIPLE).putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris))
                as ShareRequest.Open
        assertEquals(9, read.prefill.droppedFiles)
        val out = Bundle()
        saveShare(read.prefill, out)
        val parcel = Parcel.obtain()
        val restored =
            try {
                out.writeToParcel(parcel, 0)
                parcel.setDataPosition(0)
                Bundle.CREATOR.createFromParcel(parcel).apply { classLoader = ComposePrefill::class.java.classLoader }
            } finally {
                parcel.recycle()
            }
        val again = shareOnCreate(Intent(Intent.ACTION_SEND), restored) as ShareRequest.Open
        assertEquals(9, again.prefill.droppedFiles)
    }

    @Test
    fun theLogLineHoldsCountsOnly() {
        val line =
            ShareRequest
                .Open(
                    ComposePrefill(
                        to = "a@example.org, b@example.org",
                        cc = listOf("c@example.org"),
                        subject = "Secret",
                        body = "hello",
                        attachments = listOf("content://org.example.files/x"),
                    ),
                ).logLine()
        assertEquals("share read: 3 recipients, 1 files", line)
    }

    // Saved state and the activity (path 2) and MailHome's rememberSaveable (path 3).

    private val full =
        ComposePrefill(
            to = "a@example.org",
            subject = "Hi",
            body = "text",
            cc = listOf("c@example.org"),
            bcc = listOf("b@example.org"),
            attachments = listOf("content://org.example.files/x"),
            signature = true,
            textCut = true,
        )

    @Test
    fun aShareNotShownYetSurvivesTheActivityBeingRecreated() {
        val out = Bundle()
        saveShare(full, out)
        // Through a Parcel, as the system keeps it.
        val parcel = Parcel.obtain()
        val restored =
            try {
                out.writeToParcel(parcel, 0)
                parcel.setDataPosition(0)
                Bundle.CREATOR.createFromParcel(parcel).apply { classLoader = ComposePrefill::class.java.classLoader }
            } finally {
                parcel.recycle()
            }
        val intent = Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_SUBJECT, "Hi")
        assertEquals(ShareRequest.Open(full), shareOnCreate(intent, restored))
        // Already shown before the recreation: the intent isn't read again, so it opens once.
        assertNull(shareOnCreate(intent, Bundle()))
        val nothing = Bundle()
        saveShare(null, nothing)
        assertTrue(nothing.isEmpty)
    }

    @Test
    fun aNewShareIsReadButOneReopenedFromRecentsIsNot() {
        val intent = Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_SUBJECT, "Hi")
        assertEquals(
            ShareRequest.Open(ComposePrefill(to = "", subject = "Hi", signature = true)),
            shareOnCreate(intent, null),
        )
        assertNull(shareOnCreate(Intent(intent).addFlags(Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY), null))
        val saved = Bundle().also { saveShare(full, it) }
        assertNull(shareOnCreate(Intent(intent).addFlags(Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY), saved))
        assertNull(shareOnCreate(Intent(Intent.ACTION_MAIN), null))
    }

    // #1957: a second share before the first has opened Compose replaces it, and says so.
    @Test
    fun aShareArrivingWhileOneWaitsReplacesItAndIsMarked() {
        val first = ComposePrefill(to = "", body = "first", signature = true)
        val second = ComposePrefill(to = "", body = "second", signature = true)
        assertEquals(second, replaceWaiting(null, second))
        assertFalse(replaceWaiting(null, second).replacedShare)
        assertEquals(second.copy(replacedShare = true), replaceWaiting(first, second))
        // Three in a row: still one flag, so one note. An identical second share counts too.
        val third = ComposePrefill(to = "", body = "third", signature = true)
        assertEquals(third.copy(replacedShare = true), replaceWaiting(replaceWaiting(first, second), third))
        assertTrue(replaceWaiting(first, first).replacedShare)
    }

    @Test
    fun theReplacedFlagSurvivesTheActivityBeingRecreated() {
        val marked = ComposePrefill(to = "", body = "second", signature = true, replacedShare = true)
        val out = Bundle()
        saveShare(marked, out)
        val parcel = Parcel.obtain()
        val restored =
            try {
                out.writeToParcel(parcel, 0)
                parcel.setDataPosition(0)
                Bundle.CREATOR.createFromParcel(parcel).apply { classLoader = ComposePrefill::class.java.classLoader }
            } finally {
                parcel.recycle()
            }
        val read = shareOnCreate(Intent(Intent.ACTION_SEND), restored) as ShareRequest.Open
        assertTrue(read.prefill.replacedShare)
        assertEquals(marked, read.prefill)
    }

    @Test
    fun theNotesOverComposeAreTheCutOneAndTheReplacedOneOnlyWhenSet() {
        val res = app.resources
        val replaced = "An earlier share hadn’t opened yet, so this one replaced it."
        assertEquals(emptyList<String>(), shareNotes(ComposePrefill(to = ""), res))
        assertEquals(listOf(replaced), shareNotes(ComposePrefill(to = "", replacedShare = true), res))
        assertEquals(listOf(shareTextCutNote(res)), shareNotes(ComposePrefill(to = "", textCut = true), res))
        assertEquals(
            listOf(shareTextCutNote(res), replaced),
            shareNotes(ComposePrefill(to = "", textCut = true, replacedShare = true), res),
        )
        // The first share's own cut note goes with it: the second's flags decide.
        val second = replaceWaiting(ComposePrefill(to = "", textCut = true), ComposePrefill(to = ""))
        assertEquals(listOf(replaced), shareNotes(second, res))
    }

    @Test
    fun aShareWaitsWhileComposeIsOpen() {
        assertEquals(full, shareToOpen(full, composing = false))
        assertNull(shareToOpen(full, composing = true))
        assertNull(shareToOpen(null, composing = false))
    }

    @Test
    fun theComposePrefillSurvivesARotation() {
        val tester = StateRestorationTester(compose)
        var restored: ComposePrefill? = null
        var first = true
        tester.setContent {
            // As MailHome holds it; only the first composition starts with it, so a restore that lost it shows null.
            val prefill = rememberSaveable { mutableStateOf(if (first) full.copy() else null) }
            restored = prefill.value
        }
        compose.waitForIdle()
        assertEquals(full, restored)
        first = false
        restored = null
        tester.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
        assertEquals(full, restored)
    }

    @Test
    fun theManifestListsMailcraneForSharesAndMailLinks() {
        val pm = app.packageManager
        val expected = ComponentName(app.packageName, "app.mailcrane.MainActivity")
        val intents =
            listOf(
                Intent(Intent.ACTION_SEND).setType("text/plain"),
                Intent(Intent.ACTION_SEND_MULTIPLE).setType("image/*"),
                Intent(Intent.ACTION_SENDTO, Uri.parse("mailto:a@example.org")),
                Intent(Intent.ACTION_VIEW, Uri.parse("mailto:a@example.org")).addCategory(Intent.CATEGORY_BROWSABLE),
            )
        for (intent in intents) {
            val found =
                pm
                    .queryIntentActivities(
                        intent,
                        0,
                    ).map { ComponentName(it.activityInfo.packageName, it.activityInfo.name) }
            assertTrue("${intent.action} → $found", expected in found)
        }
    }
}
