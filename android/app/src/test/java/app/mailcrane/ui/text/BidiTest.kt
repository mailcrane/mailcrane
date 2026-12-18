package app.mailcrane.ui.text

import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.PersistableBundle
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.IdentitySummary
import app.mailcrane.core.MessageAddress
import app.mailcrane.ui.compose.fromChoicesOf
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #1449: user data shown among other text is isolated, and what is copied out loses the isolates. Expected strings
 * are written out with their code points (U+2068 FSI, U+2066 LRI, U+2069 PDI), not built with the helpers.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class BidiTest {
    @get:Rule
    val compose = createComposeRule()

    private val context: Context = ApplicationProvider.getApplicationContext()

    @Test
    fun aNameAndItsAddressAreEachIsolated() {
        assertEquals("\u2068Ana\u2069 \u2066<ana@example.org>\u2069", addressLabel("Ana", "ana@example.org"))
        assertEquals("\u2066ana@example.org\u2069", addressLabel("", "ana@example.org"))
        assertEquals("\u2066ana@example.org\u2069", addressLabel("   ", "ana@example.org"))
        assertEquals("\u2068Ana\u2069", addressLabel("Ana", ""))
        assertEquals("", addressLabel("", ""))
        // Its own neutral end stays inside its isolate.
        val work = addressLabel("Ana (work)", "ana@example.org")
        assertEquals("\u2068Ana (work)\u2069 \u2066<ana@example.org>\u2069", work)
    }

    @Test
    fun eachRecipientInAListIsItsOwnIsolate() {
        // How the reader joins To and Cc: the second recipient starts after the first one's last PDI.
        val to =
            listOf(MessageAddress("\u05E9\u05E8\u05D4", "sara@example.org"), MessageAddress("Ana", "ana@example.org"))
                .joinToString(", ") { addressLabel(it.name, it.email) }
        val sara = "\u2068\u05E9\u05E8\u05D4\u2069 \u2066<sara@example.org>\u2069"
        val ana = "\u2068Ana\u2069 \u2066<ana@example.org>\u2069"
        assertEquals("$sara, $ana", to)
        assertTrue(to.indexOf("\u2068Ana") > to.indexOf("sara@example.org>\u2069"))
        assertBalanced(to)
    }

    @Test
    fun aNameTheCoreCleanedStaysBalanced() {
        // A stray PDI from the server is removed by the core (#1397); what reaches the app is the cleaned value.
        val cleaned = withoutBidiControls("Ana\u2069\u202E")
        assertEquals("Ana", cleaned)
        val label = addressLabel(cleaned, "ana@example.org")
        assertEquals("\u2068Ana\u2069 \u2066<ana@example.org>\u2069", label)
        assertBalanced(label)
    }

    @Test
    fun everyBidiControlIsStripped() {
        val controls = "\u202A\u202B\u202C\u202D\u202E\u2066\u2067\u2068\u2069\u200E\u200F\u061C"
        assertEquals("ab", withoutBidiControls("a${controls}b"))
        assertEquals("plain", withoutBidiControls("plain"))
    }

    @Test
    fun theRemoveAccountTitleIsolatesTheAddress() {
        val title = context.getString(R.string.accounts_remove_title, isolate("\u05E9\u05E8\u05D4@example.org"))
        assertTrue(title, "\u2068\u05E9\u05E8\u05D4@example.org\u2069" in title)
        assertTrue(title, title.startsWith("Remove"))
    }

    @Test
    fun copyingGivesTheTextWithoutBidiControls() {
        val manager = context.getSystemService(ClipboardManager::class.java)
        compose.setContent {
            StripBidiOnCopy {
                val clipboard = LocalClipboard.current
                LaunchedEffect(Unit) {
                    clipboard.setClipEntry(
                        ClipEntry(ClipData.newPlainText("From", "\u2068Ana\u2069 \u2066<ana@example.org>\u2069")),
                    )
                }
            }
        }
        compose.waitForIdle()
        val clip = manager.primaryClip
        assertEquals("Ana <ana@example.org>", clip?.getItemAt(0)?.text?.toString())
        assertEquals("From", clip?.description?.label?.toString())
    }

    @Test
    fun textTheCoreNeverCleanedCantBreakOutOfItsIsolate() {
        // A picked file's name comes straight from its provider: its own PDI would close ours early, and its RLO
        // would reverse the rest of the sentence.
        val name = isolate("a\u2069\u202Egpj.exe")
        assertEquals("\u2068agpj.exe\u2069", name)
        assertBalanced(name)
        assertEquals("\u2066unsub@example.net\u2069", ltrIsolate("unsub@example.net\u2069"))
    }

    @Test
    fun copyingKeepsTheClipsLabelHtmlAndItems() {
        val data = ClipData.newHtmlText("From", "\u2068Ana\u2069", "<b>\u2068Ana\u2069</b>")
        data.description.extras = PersistableBundle().apply { putBoolean("app.mailcrane.test.flag", true) }
        data.addItem(ClipData.Item("\u2066ana@example.org\u2069"))
        val clean = stripped(ClipEntry(data)).clipData
        assertEquals("From", clean.description.label.toString())
        assertTrue(clean.description.hasMimeType("text/html"))
        // Extras, such as a sensitive-content flag, are kept.
        assertTrue(clean.description.extras?.getBoolean("app.mailcrane.test.flag") == true)
        assertEquals(2, clean.itemCount)
        assertEquals("Ana", clean.getItemAt(0).text.toString())
        assertEquals("<b>Ana</b>", clean.getItemAt(0).htmlText)
        assertEquals("ana@example.org", clean.getItemAt(1).text.toString())
        // Nothing to drop: the same entry is passed on.
        val plain = ClipEntry(ClipData.newPlainText("x", "plain"))
        assertTrue(stripped(plain) === plain)
    }

    @Test
    fun marksStayInsideAnIsolateAndBreakersGo() {
        // LRM, RLM and ALM order the neutrals around them and can't escape an isolate, so they are kept.
        assertEquals("\u2068a\u200F)\u2069", isolate("a\u200F)"))
        assertEquals("\u2066a\u061Cb\u200E\u2069", ltrIsolate("a\u061Cb\u200E"))
        // An embedding, override or isolate of its own is dropped.
        assertEquals("\u2068ab\u2069", isolate("a\u202Eb\u2069"))
        // Copying still drops every bidi control.
        assertEquals("a)", withoutBidiControls("a\u200F)"))
        // A name of only a mark counts as blank.
        assertEquals("\u2066ana@example.org\u2069", addressLabel("\u200F", "ana@example.org"))
    }

    private fun assertBalanced(text: String) {
        var open = 0
        for (c in text) {
            if (c in '\u2066'..'\u2068') open++
            if (c == '\u2069') open--
            assertTrue(text, open >= 0)
        }
        assertEquals(text, 0, open)
    }

    /** #1775: the same rule as the core's `strip_name_reordering`, case for case with its unit test. */
    @Test
    fun aNameLosesWhatWouldMakeItReadReordered() {
        val cases =
            listOf(
                "Ann \u202Emoc" to "Ann moc",
                "\u200Fcom\u200F.\u200Fbank" to "com.bank",
                "Ann\u061C" to "Ann",
                // An Arabic-Indic digit isn't a letter.
                "\u0661\u200F" to "\u0661",
                // A Samaritan combining mark isn't a letter.
                "\u200Fcom\u200F.\u200Fbank\u0816" to "com.bank\u0816",
                "Ann\u200E" to "Ann\u200E",
                "\u200F\u05D3\u05D5\u05D3" to "\u200F\u05D3\u05D5\u05D3",
                "\u0639\u0644\u064A\u061C Ali" to "\u0639\u0644\u064A\u061C Ali",
                "\u05D3\u202Ex\u200F" to "\u05D3x\u200F",
                // A letter outside the BMP counts: Adlam.
                "\uD83A\uDD00\u200F" to "\uD83A\uDD00\u200F",
                "Ann Example" to "Ann Example",
            )
        for ((name, want) in cases) assertEquals(name, want, withoutNameReordering(name))
    }

    /** #1775 review: a name with nothing visible left shows as no name, like the core's From. */
    @Test
    fun aNameOfOnlyMarksShowsAsEmpty() {
        for (marks in listOf("", " ", "\u200E", " \u200F ", "\u061C\u200E", "\u202E\u200F")) {
            assertEquals(marks, "", shownName(marks))
        }
        assertEquals("Ann\u200E", shownName("Ann\u200E"))
        assertEquals("com.bank", shownName("\u200Fcom\u200F.\u200Fbank"))
        assertEquals("\u200F\u05D3", shownName("\u200F\u05D3"))
    }

    /**
     * #2288: a name of only invisible characters (format characters, controls, white space) shows as no name, so a
     * chip or label gives the address instead of an empty pill. A name with one visible character keeps it all.
     */
    @Test
    fun aNameOfOnlyInvisibleCharactersShowsAsEmpty() {
        val invisible =
            listOf(
                "\u200B", // ZWSP
                "\u200E", // LRM
                "\u200F", // RLM
                "\u061C", // ALM
                "\u2060", // word joiner
                "\u200B\u200E", // a mix
                "\u200C", // ZWNJ
                "\u200D", // ZWJ alone
                "\uFEFF", // BOM
                "\u00AD", // soft hyphen
                "\u180E", // Mongolian vowel separator
                "\u2061\u2062\u2063\u2064", // invisible operators
                "\u202A\u202E", // embedding and override alone
                "\u2066\u2069", // isolates alone
                "\uDB40\uDC01", // U+E0001 LANGUAGE TAG, a supplementary-plane format character
                "\u200B \u200B", // invisible characters and a space
                "\u00A0\u2007\u202F", // no-break spaces
                "\u3164", // Hangul filler
                "\u115F\u1160\uFFA0", // the other Hangul fillers
                "\u2800", // Braille blank
                "\uFE0F\u034F", // a variation selector and CGJ with no base
                "\uDB40\uDD00", // U+E0100, a supplementary-plane variation selector
                "\u2065", // unassigned, default-ignorable
                "\uFFF0\uFFF8", // unassigned specials, default-ignorable
                "\uDB40\uDC02", // U+E0002, an unassigned tag
                "\uDB43\uDFFF", // U+E0FFF, the last default-ignorable code point
                "\u17B4\u17B5", // Khmer inherent vowels
                "\uD82F\uDCA0", // U+1BCA0 SHORTHAND FORMAT LETTER OVERLAP
                "\uD834\uDD73", // U+1D173 MUSICAL SYMBOL BEGIN BEAM
                "\uD81B\uDFE4", // U+16FE4 KHITAN SMALL SCRIPT FILLER, unassigned before Unicode 13
                "\u200B".repeat(10_000),
            )
        for (name in invisible) {
            assertEquals(name.take(40), "", visibleName(name))
            assertEquals(name.take(40), "\u2066spy@example.net\u2069", addressLabel(name, "spy@example.net"))
        }
        // A visible character among invisible ones keeps the name: a real letter, or an emoji with its joiner.
        assertEquals("\u200BAna", visibleName("\u200BAna"))
        assertEquals("\u200BA\u200B", visibleName("\u200BA\u200B"))
        val family = "\uD83D\uDC69\u200D\uD83D\uDC67" // woman ZWJ girl
        assertEquals(family, visibleName(family))
        // A combining mark on a letter is part of a visible name.
        assertEquals("Ane\u0301", visibleName("Ane\u0301"))
        // A lone surrogate draws as a replacement box, so it isn't hidden.
        assertEquals("\uD800", visibleName("\uD800"))
        // The code point just past the default-ignorable ranges is unassigned but not ignorable: it draws a box.
        assertEquals("\uDB44\uDC00", visibleName("\uDB44\uDC00"))
        assertEquals(
            "\u2068\u200BAna\u2069 \u2066<ana@example.org>\u2069",
            addressLabel("\u200BAna", "ana@example.org"),
        )
    }

    /**
     * #2288 review, #2502: the account's own name follows the core's `name_is_blank` (white space, bidi controls and
     * `mailcrane_mime::is_invisible`), so the account's page and the From picker show a name of only hidden characters
     * as From carries it: the address alone. The code points are written from Unicode's Default_Ignorable_Code_Point
     * list and the Cf category, the same table as the core's `a_name_of_only_invisible_characters_is_blank`.
     */
    @Test
    fun anAccountNameIsShownAsTheCoreSendsIt() {
        val hidden =
            listOf(
                "\u200B", // zero width space
                "\u200C", // zero width non-joiner
                "\u200D", // zero width joiner
                "\u2060", // word joiner
                "\u2064", // invisible plus
                "\u2065", // unassigned, default-ignorable
                "\uFEFF", // BOM
                "\u00AD", // soft hyphen
                "\u034F", // combining grapheme joiner
                "\u3164", // Hangul filler
                "\uFFA0", // halfwidth Hangul filler
                "\u115F\u1160", // Hangul choseong and jungseong fillers
                "\u17B4", // Khmer vowel inherent aq
                "\u180E", // Mongolian vowel separator
                "\uDB40\uDC41", // U+E0041 TAG LATIN CAPITAL LETTER A (supplementary plane)
                "\uDB40\uDC7F", // U+E007F CANCEL TAG
                "\uDB40\uDD00", // U+E0100 variation selector 17
                "\uFE0F", // variation selector 16
                "\u0600", // Arabic number sign (Cf, not default-ignorable)
                "\uFFF9", // interlinear annotation anchor (Cf, not default-ignorable)
                "\u2800", // Braille blank
                "", // empty
                " ", // a space
                "\u200E", // LRM
                "\u202E\u200F", // an override and RLM
                " \u3164\u200E \u200B\t", // hidden characters mixed with spaces and a mark
                "\u0085", // NEL: white space to Rust's char::is_whitespace, not to Java's Character.isWhitespace
                "\u00A0\u2007\u202F\u3000", // no-break and ideographic spaces
                "\u200B".repeat(10_000),
            )
        for (name in hidden) {
            val what = name.take(40)
            assertEquals(what, "", shownName(name))
            assertFalse(what, isSentAsName(name))
            assertEquals(what, "\u2066me@example.org\u2069", addressLabel(name, "me@example.org", ::isSentAsName))
        }
        // Any visible character keeps the name, hidden characters beside it included (out of scope for #2502): a
        // letter, CJK, Arabic, an emoji whose joiner and selector sit between visible characters, punctuation.
        val visible =
            listOf(
                "Ann",
                "\u5B89",
                "\u0639\u0644\u064A",
                "\uD83D\uDC69\u200D\uD83D\uDCBB", // woman ZWJ laptop
                "\u2764\uFE0F", // heart and VS16
                ".",
                "-",
                "\u200BBob",
                "\u3164x\u3164",
                // A lone combining mark isn't in the core's list, so the core sends it as a name.
                "\u0301",
                // U+001F is white space to Java but not to Rust's char::is_whitespace (#2502 review).
                "\u001F",
            )
        for (name in visible) {
            assertEquals(name, name, shownName(name))
            assertTrue(name, isSentAsName(name))
            assertEquals(
                name,
                "\u2068$name\u2069 \u2066<me@example.org>\u2069",
                addressLabel(name, "me@example.org", ::isSentAsName),
            )
        }
    }

    /**
     * #2502 review: an identity whose name the core sends as no name goes out with the account's name (the core's
     * `sender`: `from_name(..).or(account_name)`), so the From picker labels it that way, not as the address alone.
     */
    @Test
    fun anIdentityWithAnInvisibleNameIsListedWithTheAccountsName() {
        fun identity(
            id: String,
            name: String,
            email: String,
        ) = IdentitySummary(
            identityId = id,
            name = name,
            email = email,
            isWildcard = false,
            bcc = emptyList(),
            replyTo = emptyList(),
            signature = "",
        )
        val ann = AccountSummary(1, "ann@example.org", "Ann")
        val identities =
            listOf(
                identity("i-1", "\u3164", "sales@example.org"),
                identity("i-2", "\u200B\uDB40\uDC41", "help@example.org"),
                identity("i-3", "Desk", "desk@example.org"),
            )
        assertEquals(
            listOf(
                "\u2068Ann\u2069 \u2066<sales@example.org>\u2069",
                "\u2068Ann\u2069 \u2066<help@example.org>\u2069",
                "\u2068Desk\u2069 \u2066<desk@example.org>\u2069",
            ),
            fromChoicesOf(listOf(ann), mapOf(1L to identities), null, null).map { it.label },
        )
        // An account with no name of its own: the address alone, as From carries it.
        val unnamed = ann.copy(displayName = "\u3164")
        assertEquals(
            "\u2066sales@example.org\u2069",
            fromChoicesOf(listOf(unnamed), mapOf(1L to identities.take(1)), null, null).single().label,
        )
        // The account's own line: the address alone for a name of only U+3164.
        assertEquals(
            "\u2066ann@example.org\u2069",
            fromChoicesOf(listOf(unnamed), emptyMap(), null, null).single().label,
        )
    }
}
