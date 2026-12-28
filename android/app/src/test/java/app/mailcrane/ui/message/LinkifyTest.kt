package app.mailcrane.ui.message

import androidx.compose.ui.text.LinkAnnotation
import app.mailcrane.ui.compose.MailtoResult
import app.mailcrane.ui.compose.parseMailto
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.io.File
import java.time.ZoneOffset
import java.util.Locale

class LinkifyTest {
    private fun links(text: String): List<Pair<String, String>> {
        val annotated = linkify(text) {}
        return annotated.getLinkAnnotations(0, annotated.length).map {
            val url = (it.item as LinkAnnotation.Clickable).tag
            text.substring(it.start, it.end) to url
        }
    }

    @Test
    fun finds_web_links_and_addresses() {
        assertEquals(
            listOf(
                "https://example.org/a?b=1" to "https://example.org/a?b=1",
                "www.example.com" to "https://www.example.com",
                "ann@example.net" to "mailto:ann@example.net",
            ),
            links("See https://example.org/a?b=1, www.example.com or write to ann@example.net."),
        )
    }

    @Test
    fun trailing_punctuation_is_not_part_of_the_link() {
        assertEquals(listOf("http://example.org/x" to "http://example.org/x"), links("(http://example.org/x)."))
    }

    @Test
    fun ordinary_words_and_other_schemes_are_not_links() {
        assertTrue(links("e.g. version 1.2 at example dot org").isEmpty())
        assertTrue(links("javascript:alert(1) file:///etc/passwd").isEmpty())
    }

    @Test
    fun an_address_after_other_characters_is_found_as_before() {
        assertEquals(
            listOf(
                "ann@example.net" to "mailto:ann@example.net",
                "bo.b+x@mail.example.org" to "mailto:bo.b+x@mail.example.org",
                "...cy@example.com" to "mailto:...cy@example.com",
                "dee@example.io" to "mailto:dee@example.io",
            ),
            links("(ann@example.net) x/bo.b+x@mail.example.org ...cy@example.com <dee@example.io>"),
        )
        // The second address starts where the first match ended.
        assertEquals(
            listOf(
                "ann@example.net" to "mailto:ann@example.net",
                "-bob@example.org" to "mailto:-bob@example.org",
            ),
            links("ann@example.net-bob@example.org"),
        )
    }

    @Test
    fun a_domain_longer_than_any_real_one_is_not_a_link() {
        val labels = (1..130).joinToString(".") { "x$it" }
        assertTrue(links("a@$labels.example.com").isEmpty())
        // The label bound backs off to a shorter domain that ends in letters: still not a link.
        assertTrue(links("a@ab.cd" + ".1".repeat(200) + ".com").isEmpty())
        // A Kelvin sign isn't a domain letter, so it can't hide the rest of the run from the count.
        assertTrue(links("a@b\u212A" + ".bb".repeat(200) + ".com").isEmpty())
        // Upper-case schemes and addresses are still links.
        assertEquals(listOf("HTTPS://EXAMPLE.COM" to "HTTPS://EXAMPLE.COM"), links("HTTPS://EXAMPLE.COM"))
        assertEquals(listOf("ANN@EXAMPLE.COM" to "mailto:ANN@EXAMPLE.COM"), links("ANN@EXAMPLE.COM"))
        // 253 characters is still a domain.
        val d253 = "a".repeat(63) + "." + "b".repeat(63) + "." + "c".repeat(63) + "." + "d".repeat(57) + ".com"
        assertEquals(253, d253.length)
        assertEquals(listOf("x@$d253" to "mailto:x@$d253"), links("x@$d253"))
        val long = "a".repeat(63)
        assertEquals(1, links("a@$long.$long.$long.example.com").size)
    }

    // A hostile plain body: long runs with no space and no "@", a long address-like run, and many
    // "@"s, each of which took quadratic time before #2250 (200 000 characters: minutes), and long
    // dotted domains, which overflowed the regex engine's stack.
    @Test(timeout = 5_000)
    fun long_runs_are_scanned_in_linear_time() {
        val n = 200_000
        assertTrue(links("a".repeat(n)).isEmpty())
        assertTrue(links("a.".repeat(n / 2)).isEmpty())
        assertTrue(links("Zm9v".repeat(n / 4) + "=").isEmpty())
        assertTrue(links("a@" + "b".repeat(n)).isEmpty())
        assertTrue(links("a@" + "b.".repeat(n / 2) + "c").isEmpty())
        assertTrue(links("a@" + "bb.".repeat(n / 3)).isEmpty())
        assertTrue(links("a@".repeat(n / 2)).isEmpty())
        assertEquals(1, links("a".repeat(n) + "@example.org").size)
    }

    /** The To field Compose opens with when [address]'s link is tapped. */
    private fun composeTo(address: String): String {
        val (shown, url) = links(address).single()
        assertEquals(address, shown)
        return (parseMailto(url) as MailtoResult.Prefill).prefill.to
    }

    @Test
    fun a_tapped_address_opens_compose_with_exactly_that_address() {
        // #2257: decoded, these were two recipients, and "aA@example.com".
        assertEquals("ceo%40bank.example%2Cspy@evil.example", composeTo("ceo%40bank.example%2Cspy@evil.example"))
        assertEquals("a%41@example.com", composeTo("a%41@example.com"))
        assertEquals("ann@example.net", composeTo("ann@example.net"))
    }

    @Test
    fun every_mailto_delimiter_is_escaped() {
        assertEquals("a%25b%3Fc%23d%2Ce%3Bf@x.example", mailtoEscaped("a%b?c#d,e;f@x.example"))
    }

    @Test
    fun the_text_is_unchanged() {
        val text = "Hello https://example.org\nBye"
        assertEquals(text, linkify(text) {}.text)
    }

    @Test
    fun full_date_handles_any_value() {
        assertTrue(formatFullDate(1_772_445_600, ZoneOffset.UTC, Locale.UK).contains("2026"))
        assertEquals("", formatFullDate(Long.MAX_VALUE, ZoneOffset.UTC, Locale.UK))
        assertEquals("", formatFullDate(Long.MIN_VALUE, ZoneOffset.UTC, Locale.UK))
    }

    // #1964: a plain-text link ends at a bidi control or zero-width character, so what it shows is what it opens.
    private val controls =
        listOf('\u061C', '\u200B', '\u200E', '\u200F') + ('\u202A'..'\u202E') + ('\u2066'..'\u2069') + '\uFEFF'

    @Test
    fun an_override_inside_a_link_ends_it() {
        val body = "see https://evil.example/\u202Emoc.lapyap.www//:sptth now"
        assertEquals(listOf("https://evil.example/" to "https://evil.example/"), links(body))
        assertEquals(body, linkify(body) {}.text)
    }

    @Test
    fun every_bidi_and_zero_width_character_ends_a_link() {
        for (c in controls) {
            assertEquals(
                "U+%04X".format(c.code),
                listOf(
                    "https://example.org/a" to "https://example.org/a",
                    "www.example.org/x" to "https://www.example.org/x",
                ),
                // A new line, so an override the first link leaves open can't unlink the second.
                links("https://example.org/a${c}b\nwww.example.org/x${c}y"),
            )
        }
    }

    @Test
    fun a_link_without_them_is_unchanged() {
        assertEquals(
            listOf(
                "https://example.org/a?b=c#d" to "https://example.org/a?b=c#d",
                "www.example.org/x" to "https://www.example.org/x",
            ),
            links("https://example.org/a?b=c#d, www.example.org/x."),
        )
    }

    @Test
    fun a_left_to_right_control_before_the_scheme_still_links_the_url() {
        for (c in listOf('\u202A', '\u202D', '\u2066', '\u200E', '\u200F', '\u200B')) {
            assertEquals(
                "U+%04X".format(c.code),
                listOf("https://example.org" to "https://example.org"),
                links("${c}https://example.org"),
            )
        }
    }

    @Test
    fun an_override_before_the_scheme_links_nothing() {
        // #1964 review: shown as https://www.paypal.com/elpmaxe.live//:sptth, it would open evil.example.
        assertTrue(links("\u202Ehttps://evil.example/moc.lapyap.www//:sptth").isEmpty())
        assertTrue(links("hi \u202Ewww.evil.example/moc.lapyap.www").isEmpty())
        assertTrue(links("\u202Emoc.lapyap@evil.example").isEmpty())
        for (c in listOf('\u202B', '\u202E', '\u2067', '\u2068')) {
            assertTrue("U+%04X".format(c.code), links("a ${c}b https://example.org").isEmpty())
        }
    }

    @Test
    fun a_closed_override_or_a_new_line_links_again() {
        val ok = listOf("https://example.org" to "https://example.org")
        assertEquals(ok, links("\u202Eabc\u202C https://example.org"))
        assertEquals(ok, links("\u2067abc\u2069 https://example.org"))
        assertEquals(ok, links("\u202Eabc\nhttps://example.org"))
        // A PDI also closes the override opened inside its isolate.
        assertEquals(ok, links("\u2066a\u202Eb\u2069 https://example.org"))
        // An LRE or LRI inside an override shows its text in stored order; closing it reopens the override.
        assertEquals(ok, links("\u202E\u202Ahttps://example.org\u202C"))
        assertTrue(links("\u202E\u202Aa\u202C https://example.org").isEmpty())
    }

    @Test
    fun a_stray_close_neither_closes_an_isolate_nor_errs() {
        // A PDF can't close an isolate, and a PDI with none open is ignored (UAX #9).
        assertTrue(links("\u2067a\u202C https://example.org").isEmpty())
        assertTrue(links("\u202E\u2069 https://example.org").isEmpty())
        assertEquals(
            listOf("https://example.org" to "https://example.org"),
            links("\u202C\u2069 https://example.org"),
        )
    }

    @Test
    fun too_many_open_at_once_links_nothing_until_the_next_line() {
        val ok = listOf("https://example.org" to "https://example.org")
        val lre = "\u202A"
        assertEquals(ok, links(lre.repeat(60) + "https://example.org"))
        assertTrue(links(lre.repeat(61) + "https://example.org").isEmpty())
        // Past UAX #9's depth of 125 an LRE is ignored, so the RLO before it would still reverse the link.
        assertTrue(links("\u202B\u202A".repeat(62) + "\u202E\u202Ahttps://evil.example/moc.lapyap.www").isEmpty())
        assertTrue(links(lre.repeat(61) + "\u202C".repeat(61) + " https://example.org").isEmpty())
        assertEquals(ok, links(lre.repeat(1000) + "\nhttps://example.org"))
    }

    @Test
    fun a_zero_width_joiner_or_non_joiner_keeps_the_link_whole() {
        val persian = "https://fa.wikipedia.org/wiki/\u0645\u06CC\u200C\u062E\u0648\u0627\u0647\u0645"
        assertEquals(listOf(persian to persian), links("$persian ok"))
        val emoji = "https://example.org/\uD83D\uDC69\u200D\uD83D\uDCBB"
        assertEquals(listOf(emoji to emoji), links(emoji))
        assertEquals(persian, shownLinkUrl(persian))
    }

    @Test
    fun a_control_right_after_the_scheme_links_nothing() {
        assertTrue(links("https://\u202Eexample.org").isEmpty())
        assertTrue(links("\u202E\u200B\u2066").isEmpty())
    }

    @Test
    fun punctuation_before_a_control_is_still_trimmed() {
        assertEquals(listOf("https://example.org" to "https://example.org"), links("https://example.org.\u202E"))
    }

    /**
     * #3159: the invisible characters a link also ends at, by Unicode name: SOFT HYPHEN, COMBINING GRAPHEME JOINER,
     * HANGUL CHOSEONG FILLER, HANGUL JUNGSEONG FILLER, MONGOLIAN VOWEL SEPARATOR, WORD JOINER, FUNCTION APPLICATION,
     * INVISIBLE TIMES, INVISIBLE SEPARATOR, INVISIBLE PLUS, HANGUL FILLER, HALFWIDTH HANGUL FILLER, and the tag block
     * U+E0000-U+E007F (LANGUAGE TAG, TAG SPACE, TAG LATIN CAPITAL LETTER A, CANCEL TAG among them).
     */
    private val invisible =
        listOf(
            "\u00AD",
            "\u034F",
            "\u115F",
            "\u1160",
            "\u180E",
            "\u2060",
            "\u2061",
            "\u2062",
            "\u2063",
            "\u2064",
            "\u3164",
            "\uFFA0",
            String(Character.toChars(0xE0000)),
            String(Character.toChars(0xE0001)),
            String(Character.toChars(0xE0020)),
            String(Character.toChars(0xE0041)),
            String(Character.toChars(0xE007F)),
        )

    private fun name(c: String) = "U+%04X".format(c.codePointAt(0))

    @Test
    fun every_invisible_character_ends_a_link() {
        for (c in invisible) {
            assertEquals(
                name(c),
                listOf(
                    "https://example.org/a" to "https://example.org/a",
                    "www.example.org/x" to "https://www.example.org/x",
                ),
                links("https://example.org/a${c}b\nwww.example.org/x$c$c"),
            )
        }
    }

    @Test
    fun an_invisible_character_before_the_scheme_still_links_the_rest() {
        for (c in invisible) {
            val ok = listOf("https://example.org/a" to "https://example.org/a")
            assertEquals(name(c), ok, links("${c}https://example.org/a"))
            assertEquals(name(c), ok, links("see $c${c}https://example.org/a"))
            // A letter before it doesn't make the scheme part of a word.
            assertEquals(name(c), ok, links("x${c}https://example.org/a"))
        }
    }

    @Test
    fun a_link_glued_on_by_an_invisible_character_is_not_linked() {
        // One underline would open two places (#3159 review): "…/a" then, unseen, "www.evil.example/login".
        assertEquals(whole("https://example.org/a"), links("https://example.org/a\u2060www.evil.example/login"))
        for (c in invisible) {
            assertEquals(name(c), whole("https://example.org/a"), links("https://example.org/a${c}https://b.example"))
            assertEquals(name(c), whole("https://example.org/a"), links("https://example.org/a$c${c}bob@b.example"))
        }
        // A joiner, non-joiner or variation selector in the gap draws as nothing too (#3215 review).
        val a = whole("https://example.org/a")
        assertEquals(a, links("https://example.org/a\u2060\u200Dbob@evil.example"))
        assertEquals(a, links("https://example.org/a\u2060\u200D\u2060https://evil.example"))
        assertEquals(a, links("https://example.org/a\u2060\u200Cbob@evil.example"))
        assertEquals(a, links("https://example.org/a\u2060\uFE0Fbob@evil.example"))
        assertEquals(a, links("https://example.org/a\u2060\uFE00\u2060www.evil.example/login"))
        assertEquals(a, links("https://example.org/a\u2060\uDB40\uDD00bob@evil.example"))
        // So does any other format character, such as an interlinear annotation mark or a hieroglyph control.
        assertEquals(a, links("https://example.org/a\u2060\uFFF9bob@evil.example"))
        assertEquals(a, links("https://example.org/a\u2060\uD80D\uDC30bob@evil.example"))
        // Anything visible between them, a space here, keeps them apart.
        assertEquals(
            whole("https://example.org/a") + whole("https://b.example"),
            links("https://example.org/a \u2060https://b.example"),
        )
    }

    @Test
    fun a_hangul_filler_alone_as_the_host_links_nothing() {
        assertTrue(links("https://\u3164").isEmpty())
        assertTrue(links("https://\u3164.example.org").isEmpty())
    }

    @Test
    fun a_variation_selector_keeps_an_emoji_link_whole() {
        // VARIATION SELECTOR-16 is part of how emoji are written, as ZWJ is; it hides nothing.
        val flag = "https://example.org/\uD83C\uDFF3\uFE0F\u200D\uD83C\uDF08"
        assertEquals(listOf(flag to flag), links(flag))
    }

    /** The flag of Scotland: U+1F3F4, the tags "gbsct" and the cancel tag (UTS #51 ED-14a). */
    private val scotland =
        "\uD83C\uDFF4" + "gbsct".map { String(Character.toChars(0xE0000 + it.code)) }.joinToString("") +
            String(Character.toChars(0xE007F))

    /** [url] linked whole, to itself. */
    private fun whole(url: String) = listOf(url to url)

    @Test
    fun a_flag_tag_sequence_keeps_a_link_whole() {
        // Its tags draw the flag, so they hide nothing (#3159 review); the link goes on after it.
        val link = "https://example.org/teams/$scotland/x"
        assertEquals(whole(link), links("see $link now"))
        assertEquals(whole(link), links(link))
        val two = "https://example.org/$scotland$scotland"
        assertEquals(whole(two), links(two))
        // Right after the scheme too.
        assertEquals(whole("https://\uD83C\uDFF4.example.org/"), links("https://\uD83C\uDFF4.example.org/"))
        assertEquals(whole("https://$scotland.example.org/"), links("https://$scotland.example.org/"))
        // A black flag with no tags is an ordinary character in a link.
        assertEquals(whole("https://example.org/\uD83C\uDFF4/x"), links("https://example.org/\uD83C\uDFF4/x"))
    }

    @Test
    fun a_tag_outside_a_flag_still_ends_the_link() {
        val tag = String(Character.toChars(0xE0067))
        // After the flag, or with no flag before it, or a flag with no cancel tag: hidden.
        assertEquals(whole("https://example.org/$scotland"), links("https://example.org/$scotland${tag}b"))
        assertEquals(whole("https://example.org/a"), links("https://example.org/a${tag}b"))
        assertEquals(whole("https://example.org/\uD83C\uDFF4"), links("https://example.org/\uD83C\uDFF4${tag}b"))
    }

    @Test
    fun the_preview_cut_does_not_leave_half_a_flag() {
        // The cut at LINK_PREVIEW_SHOWN_CHARS falls inside the flag: its tags would be left, drawn as nothing.
        val head = "https://example.org/" + "a".repeat(LINK_PREVIEW_SHOWN_CHARS - 24)
        val shown = shownPreviewUrl(head + scotland + "b".repeat(100))
        assertEquals(head + "\uD83C\uDFF4…", shown)
        // A flag wholly before the cut is kept.
        assertEquals("https://example.org/$scotland", shownPreviewUrl("https://example.org/$scotland"))
    }

    @Test
    fun a_tag_run_that_is_no_recommended_flag_stays_hidden() {
        // "login" in tags draws as the plain black flag: the text it spells would be hidden (#3159 review).
        val spelt =
            "\uD83C\uDFF4" + "login".map { String(Character.toChars(0xE0000 + it.code)) }.joinToString("") +
                String(Character.toChars(0xE007F))
        assertEquals(whole("https://example.org/\uD83C\uDFF4"), links("https://example.org/$spelt/x"))
        assertEquals("https://example.org/\uD83C\uDFF4/x", shownLinkUrl("https://example.org/$spelt/x"))
        assertTrue(holdsLinkStops("https://example.org/$spelt"))
        assertEquals("\uD83C\uDFF4.pdf", oneLine("$spelt.pdf"))
    }

    @Test
    fun a_flag_tag_sequence_is_kept_in_a_file_name_and_the_preview() {
        assertEquals("$scotland.pdf", oneLine("$scotland.pdf"))
        assertEquals("https://example.org/$scotland", shownLinkUrl("https://example.org/$scotland"))
        assertFalse(holdsLinkStops("https://example.org/$scotland"))
        // A stray tag next to the flag is still dropped, and still counts.
        val stray = "https://example.org/$scotland" + String(Character.toChars(0xE0041))
        assertEquals("https://example.org/$scotland", shownLinkUrl(stray))
        assertTrue(holdsLinkStops(stray))
    }

    @Test
    fun a_file_name_drops_the_invisible_characters_too() {
        // The preview and a file name share the set (#3159): "a\u2060b" can't hide a character in an attachment name.
        assertEquals("ab", oneLine("a\u2060b"))
        assertEquals("ab", oneLine("a" + String(Character.toChars(0xE0041)) + "b"))
        for (c in invisible) assertEquals(name(c), "ab", oneLine("a${c}b"))
        // ZWNJ and ZWJ are dropped from a name as before.
        assertEquals("ab", oneLine("a\u200Cb"))
    }

    @Test
    fun the_preview_drops_the_invisible_characters() {
        assertEquals("https://example.org/login", shownLinkUrl("https://example.org/log\u200Bin"))
        for (c in invisible) {
            assertEquals(name(c), "https://example.org/login", shownLinkUrl("https://example.org/log${c}in"))
        }
    }

    @Test
    fun the_preview_dialog_shows_no_control() {
        assertEquals(
            "https://evil.example/moc.lapyap.www//:sptth",
            shownLinkUrl("https://evil.example/\u202Emoc.lapyap.www//:sptth"),
        )
        assertEquals("https://example.org/a", shownLinkUrl("https://example.org/a"))
    }

    /**
     * The plain body of tests/fixtures/mime/[name] as parsed: after the blank line, quoted-printable decoded as UTF-8,
     * with LF line ends. Its bidi controls are still in it; the reader's copy drops them ([asTheReaderGetsIt]).
     */
    private fun fixtureBody(name: String): String {
        val eml = File("../../tests/fixtures/mime/$name").readText(Charsets.US_ASCII).replace("\r\n", "\n")
        val qp = eml.substringAfter("\n\n").replace("=\n", "")
        val bytes = ByteArrayOutputStream()
        var i = 0
        while (i < qp.length) {
            if (qp[i] == '=') {
                bytes.write(qp.substring(i + 1, i + 3).toInt(16))
                i += 3
            } else {
                bytes.write(qp[i].code)
                i++
            }
        }
        return bytes.toString(Charsets.UTF_8.name())
    }

    /**
     * [body] as the core hands a plain body to the screen: without bidi embeddings, overrides and isolates
     * (`mailcrane_mime::shown_chars`, #2549). The core's test
     * `the_bidi_link_fixtures_reach_the_reader_without_their_overrides` checks its copy has the same link lines.
     */
    private fun asTheReaderGetsIt(body: String): String = body.filterNot { it in bidiDropped }

    /** The embeddings, overrides and isolates: U+202A-U+202E and U+2066-U+2069. */
    private val bidiDropped = "\u202A\u202B\u202C\u202D\u202E\u2066\u2067\u2068\u2069"

    /** The bidi fixtures of #3168 QA, and the links the screen shows for each. */
    private val bidiFixtures =
        listOf(
            "link-bidi-override-before.eml" to listOf("https://example.org/moc.lapyap.www"),
            "link-bidi-inside.eml" to listOf("https://example.org/moc.lapyap.www//:sptth"),
            "link-lri-wrapped.eml" to List(2) { "https://example.org/isolated" },
            "link-override-closed.eml" to listOf("https://example.org/closed", "https://example.org/open"),
        )

    @Test
    fun the_bidi_qa_fixtures_link_what_the_reader_shows() {
        // #3215 QA: on a device the reader never gets the override, so each line shows in stored order and its link
        // is underlined whole and opens what it shows.
        for ((name, want) in bidiFixtures) {
            val shown = asTheReaderGetsIt(fixtureBody(name))
            assertEquals(name, want.map { it to it }, links(shown))
        }
    }

    @Test
    fun the_bidi_qa_fixtures_keep_the_guard_if_an_override_got_through() {
        // linkify's own guard, for text that still holds its overrides: nothing drawn reversed is linked.
        assertEquals(emptyList<Pair<String, String>>(), links(fixtureBody("link-bidi-override-before.eml")))
        assertEquals(
            listOf("https://example.org/" to "https://example.org/"),
            links(fixtureBody("link-bidi-inside.eml")),
        )
        assertEquals(
            List(2) { "https://example.org/isolated" to "https://example.org/isolated" },
            links(fixtureBody("link-lri-wrapped.eml")),
        )
        assertEquals(
            listOf("https://example.org/closed" to "https://example.org/closed"),
            links(fixtureBody("link-override-closed.eml")),
        )
    }
}
