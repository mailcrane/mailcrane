package app.mailcrane.ui.text

import android.content.ClipData
import android.content.ClipDescription
import androidx.compose.material3.LocalTextStyle
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.Clipboard
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.NativeClipboard
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextDirection

// User data shown among other text keeps its own direction (#1449, Unicode UAX #9). The core has already removed
// the sender's own bidi controls (#315, #1397); text from elsewhere (a picked file's name, a parsed URL) may not
// have, so the helpers drop any embedding, override or isolate first, and the isolates added here are always
// balanced. The characters are escaped: lint's BidiSpoofing rejects them raw in source.

/** [text] between FIRST STRONG ISOLATE and POP DIRECTIONAL ISOLATE: its direction is its own, and it can't
 * reorder the text around it. For names, subjects, folder and file names given to a string resource. */
internal fun isolate(text: String): String = "\u2068${withoutIsolateBreakers(text)}\u2069"

/** [text] between LEFT-TO-RIGHT ISOLATE and POP DIRECTIONAL ISOLATE: for an email address, which is always LTR. */
internal fun ltrIsolate(text: String): String = "\u2066${withoutIsolateBreakers(text)}\u2069"

/**
 * A name and its address on one line, each in its own isolate, so an RTL name can't move the address into it
 * (#1449): FSI `Ana` PDI, a space, then LRI `<ana@example.org>` PDI. A blank name gives the address alone, a
 * blank address the name alone, and both blank give "". [hasName] says whether the name counts: by default
 * [hasVisibleCharacter], so a name with nothing visible (only bidi controls, ZWSP, a word joiner and the like) gives
 * the address rather than an empty isolate (#2288). The From picker passes [isSentAsName] instead, so it shows the
 * name the core will send.
 */
internal fun addressLabel(
    name: String,
    email: String,
    hasName: (String) -> Boolean = ::hasVisibleCharacter,
): String {
    val hasName = hasName(name)
    val hasEmail = withoutBidiControls(email).isNotBlank()
    return when {
        hasName && hasEmail -> isolate(name) + " " + ltrIsolate("<$email>")
        hasEmail -> ltrIsolate(email)
        hasName -> isolate(name)
        else -> ""
    }
}

/** Whether [c] is a bidi embedding, override, isolate or mark: the same set as the core's `is_bidi_control`. */
internal fun isBidiControl(c: Char): Boolean =
    c in '\u202A'..'\u202E' || c in '\u2066'..'\u2069' || c == '\u200E' || c == '\u200F' || c == '\u061C'

/**
 * Whether [c] is an embedding, override or isolate: what could unbalance or escape an isolate we add. The marks
 * (LRM, RLM, ALM) can't, and they order the neutral characters around them, so they stay inside an isolate.
 */
internal fun isIsolateBreaker(c: Char): Boolean = c in '\u202A'..'\u202E' || c in '\u2066'..'\u2069'

/**
 * [name] as the core sends it in From (#1775): without embeddings, overrides and isolates ([isIsolateBreaker]), and
 * without RLM and ALM when it has no right-to-left letter, where they only make it read reordered. The same rule as
 * the core's `strip_name_reordering`, so a name stored before #1775 opens in the Your name dialog the way it will be
 * saved, and shows on the account's page the way recipients see it. LRM, and the marks in a right-to-left name, stay.
 */
internal fun withoutNameReordering(name: String): String {
    val marksGo = !hasRightToLeftLetter(name)
    return name.filterNot { isIsolateBreaker(it) || (marksGo && (it == '\u200F' || it == '\u061C')) }
}

/**
 * Whether the core sends [name] in From as a name: it has something other than white space, bidi controls and
 * characters the core counts as invisible ([isBlankAsTheCoreSees]), the negation of the core's `name_is_blank`
 * (#1775, #2502). A name of only ZWSP or a Hangul filler is sent as no name, so the account's page and the From
 * picker show the address alone, as From carries it (#2288 review).
 */
internal fun isSentAsName(name: String): Boolean = !isBlankAsTheCoreSees(name)

/**
 * [name] as it shows on its own: [withoutNameReordering], and empty when nothing is left that the core counts as
 * visible ([isBlankAsTheCoreSees]: only white space, direction marks and the core's invisible characters). The core
 * sends such a name as no name (#1775, #2502), so it shows as "Not set" or the address rather than as a blank title.
 * The same rule as the core's, so the account's page says what From sends.
 */
internal fun shownName(name: String): String = withoutNameReordering(name).takeUnless(::isBlankAsTheCoreSees).orEmpty()

/**
 * Whether the core's `name_is_blank` (mailcrane-core `account/setup.rs`) counts [name] as no name: every code point is
 * white space as Rust's `char::is_whitespace` reads it ([WHITE_SPACE]), a bidi control (all inside [DEFAULT_IGNORABLE])
 * or one the core's `mailcrane_mime::is_invisible` lists ([isCoreInvisible]). Read by code point, so a
 * supplementary-plane tag character counts too (#2502).
 */
private fun isBlankAsTheCoreSees(name: String): Boolean =
    name.codePoints().allMatch { c -> WHITE_SPACE.any { c in it } || isCoreInvisible(c) }

/**
 * Unicode's White_Space property, which Rust's `char::is_whitespace` follows. Not Java's [Character.isWhitespace] or
 * [Character.isSpaceChar]: those count U+001C-U+001F and leave out U+0085 (NEL), so the app would disagree with the
 * core on those names (#2502 review).
 */
private val WHITE_SPACE =
    listOf(
        0x0009..0x000D,
        0x0020..0x0020,
        0x0085..0x0085,
        0x00A0..0x00A0,
        0x1680..0x1680,
        0x2000..0x200A,
        0x2028..0x2029,
        0x202F..0x202F,
        0x205F..0x205F,
        0x3000..0x3000,
    )

/**
 * Whether [c] is in the core's `mailcrane_mime::is_invisible` (mailcrane-mime `filename.rs`; `invisible.rs` once #2489
 * moves it), mirrored code point for code point rather than taken from [Character.getType], so the app agrees with the
 * core on every device: every [DEFAULT_IGNORABLE] code point, plus [CORE_INVISIBLE_NOT_IGNORABLE]. Narrower than
 * [hasVisibleCharacter], which also hides every control and lone combining mark: that one decides how someone else's
 * name shows, this one what the core sends (#2502).
 */
private fun isCoreInvisible(c: Int): Boolean =
    DEFAULT_IGNORABLE.any { c in it } || CORE_INVISIBLE_NOT_IGNORABLE.any { c in it }

/**
 * The rest of the core's `mailcrane_mime::is_invisible` list: the Cf format characters (Unicode 15) that aren't
 * default-ignorable (the prepended concatenation marks, interlinear annotation and Egyptian hieroglyph format
 * controls), and the two blank letters that aren't default-ignorable, the Braille blank and KHITAN SMALL SCRIPT FILLER.
 * Change it with the core's list (#2502).
 */
private val CORE_INVISIBLE_NOT_IGNORABLE =
    listOf(
        0x0600..0x0605,
        0x06DD..0x06DD,
        0x070F..0x070F,
        0x0890..0x0891,
        0x08E2..0x08E2,
        0xFFF9..0xFFFB,
        0x110BD..0x110BD,
        0x110CD..0x110CD,
        0x13430..0x1343F,
        0x2800..0x2800,
        0x16FE4..0x16FE4,
    )

/**
 * Someone else's name as a chip, a suggestion or the message list shows it: [shownName], and empty when nothing in it
 * is visible ([hasVisibleCharacter]), so `"\u200B" <spy@evil.example>` shows its address rather than an empty chip
 * that hides it (#2288).
 */
internal fun visibleName(name: String): String = shownName(name).takeIf(::hasVisibleCharacter).orEmpty()

/**
 * Whether [text] has a character that draws something: one that isn't white space, a control (Cc) or a format
 * character (Cf: the direction marks and controls, ZWSP, ZWNJ, ZWJ, the word joiner and invisible operators
 * U+2060-U+2064, BOM, soft hyphen, the tags from U+E0001), a combining mark with nothing to combine with (Mn: the
 * variation selectors, CGJ U+034F), a letter that draws as blank (the Hangul fillers, the Braille blank U+2800), or a
 * default-ignorable code point, assigned or not ([DEFAULT_IGNORABLE]). A combining mark after a letter is part of that
 * letter, which is visible. Read by code point, so a supplementary-plane format character counts too; a lone surrogate
 * is kept as visible, since it draws as a replacement box. U+180E is listed on its own: it was a space separator
 * before Unicode 6.3, and an older runtime's tables may still say so (#2288).
 */
internal fun hasVisibleCharacter(text: String): Boolean = text.codePoints().anyMatch { !isInvisible(it) }

/**
 * Whether [text] isn't empty and every character in it is one [hasVisibleCharacter] counts as invisible but isn't
 * white space: nothing in it leaves a gap, so what stands on either side of it draws as one run. Between two links
 * that is one underline that opens two places (#3159, #3215 review); a space, which shows as a gap, keeps them apart.
 */
internal fun drawsAsNothing(text: CharSequence): Boolean =
    text.isNotEmpty() &&
        text.codePoints().allMatch {
            isInvisible(it) &&
                !Character.isWhitespace(it) &&
                !Character.isSpaceChar(it) &&
                WHITE_SPACE.none { r -> it in r }
        }

private fun isInvisible(c: Int): Boolean =
    Character.isWhitespace(c) ||
        Character.isSpaceChar(c) ||
        c == 0x180E ||
        c in BLANK_LOOKING ||
        DEFAULT_IGNORABLE.any { c in it } ||
        Character.getType(c).let {
            it == Character.FORMAT.toInt() ||
                it == Character.CONTROL.toInt() ||
                // A combining mark draws nothing without a letter to sit on: variation selectors, CGJ and the like.
                it == Character.NON_SPACING_MARK.toInt()
        }

/**
 * Letters and symbols that draw as blank space: the Hangul fillers, the Braille blank (#2288 review) and KHITAN SMALL
 * SCRIPT FILLER U+16FE4, which an older runtime's tables (Unicode before 13) read as unassigned.
 */
private val BLANK_LOOKING = setOf(0x115F, 0x1160, 0x3164, 0xFFA0, 0x2800, 0x16FE4)

/**
 * The Default_Ignorable_Code_Point ranges (Unicode 15, DerivedCoreProperties.txt), the same list as the core's
 * `is_default_ignorable` (mailcrane-mime `filename.rs`, #1498; `DefaultIgnorableParityTest` checks it). Android draws
 * these as nothing, unassigned ones too (U+2065, U+FFF0-U+FFF8, most of the tag block), which [Character.getType] reads
 * as UNASSIGNED; listing them also covers a device whose tables are older than the character (#2288 review).
 */
private val DEFAULT_IGNORABLE =
    listOf(
        0x00AD..0x00AD,
        0x034F..0x034F,
        0x061C..0x061C,
        0x115F..0x1160,
        0x17B4..0x17B5,
        0x180B..0x180F,
        0x200B..0x200F,
        0x202A..0x202E,
        0x2060..0x206F,
        0x3164..0x3164,
        0xFE00..0xFE0F,
        0xFEFF..0xFEFF,
        0xFFA0..0xFFA0,
        0xFFF0..0xFFF8,
        0x1BCA0..0x1BCA3,
        0x1D173..0x1D17A,
        0xE0000..0xE0FFF,
    )

/** Whether [text] has a letter of a script written right to left: bidi class R or AL (Hebrew, Arabic and others). */
private fun hasRightToLeftLetter(text: String): Boolean =
    text.codePoints().anyMatch { c ->
        // The letter check leaves out RLM and ALM themselves, which are R and AL but not letters.
        Character.isLetter(c) &&
            Character.getDirectionality(c).let {
                it == Character.DIRECTIONALITY_RIGHT_TO_LEFT || it == Character.DIRECTIONALITY_RIGHT_TO_LEFT_ARABIC
            }
    }

private fun withoutIsolateBreakers(text: String): String =
    if (text.none(::isIsolateBreaker)) text else text.filterNot(::isIsolateBreaker)

/** [text] without bidi controls: what leaves the app (copy, share) holds no isolate of ours (#1449). */
internal fun withoutBidiControls(text: String): String =
    if (text.none(::isBidiControl)) text else text.filterNot(::isBidiControl)

/** The text style in place, with its direction taken from the text itself rather than the layout (#1449). */
@Composable
@ReadOnlyComposable
internal fun ownDirection(): TextStyle = LocalTextStyle.current.copy(textDirection = TextDirection.Content)

/**
 * A reply or forward prefix, repeated or not ("Re: ", "Fwd: Re: ", "AW:", "Re[2]: "), with the spaces and any bidi
 * marks or controls around it (a sender's client may lead with an LRM or RLM). The words are the core's threading
 * list (threading/links.rs `PREFIXES`, other languages' "Re" and "Fwd" included): keep the two in step. The controls
 * are escaped: lint's BidiSpoofing rejects them raw in source.
 */
private val SUBJECT_PREFIX =
    Regex(
        """^(?:[\s\u200E\u200F\u061C\u202A-\u202E\u2066-\u2069]*(?:re|fwd?|aw|wg|sv|vs|antw|tr|rif|r|res|enc|odp|pd|ynt|atb)\s*(?:\[\d+]|\(\d+\))?\s*:)+\s*""",
        RegexOption.IGNORE_CASE,
    )

/**
 * The direction a subject is laid out in: its own text's, with a leading reply or forward prefix left out (#1868).
 * Taken from the first strong character (UAX #9, P2), "Re: " would make an Arabic or Hebrew subject read left to
 * right; after the prefix, its first strong character decides, by code point (so a letter outside the BMP counts)
 * and, as in P2, not counting what is inside an isolate. Null without a prefix, or with nothing strong after it:
 * the Text keeps the direction it had.
 */
internal fun subjectDirection(subject: String): TextDirection? {
    val prefix = SUBJECT_PREFIX.find(subject) ?: return null
    return firstStrongDirection(subject, prefix.range.last + 1)
}

/**
 * The direction a list row lays its subject out in (#3000): as [subjectDirection] after a reply or forward prefix,
 * and without one, from the subject's own first strong character, so an Arabic or Hebrew subject is right to left
 * in an English layout. Null with nothing strong in it ("2026", or "Re: 2026"): the row keeps the layout's
 * direction. Read from the subject alone, never from a preview drawn after it on the same line.
 */
internal fun rowSubjectDirection(subject: String): TextDirection? {
    val prefix = SUBJECT_PREFIX.find(subject)
    return firstStrongDirection(subject, prefix?.let { it.range.last + 1 } ?: 0)
}

/**
 * The direction of [text]'s first strong character from [start] on (UAX #9, P2), by code point (so a letter outside
 * the BMP counts) and not counting what is inside an isolate. Null with none.
 */
private fun firstStrongDirection(
    text: String,
    start: Int,
): TextDirection? {
    var isolates = 0
    var i = start
    while (i < text.length) {
        val cp = text.codePointAt(i)
        i += Character.charCount(cp)
        when (cp) {
            // LRI, RLI, FSI open an isolate; PDI closes one (an unmatched PDI is ignored, as in UAX #9).
            0x2066, 0x2067, 0x2068 -> isolates++
            0x2069 -> if (isolates > 0) isolates--
            else ->
                if (isolates == 0) {
                    when (Character.getDirectionality(cp)) {
                        Character.DIRECTIONALITY_LEFT_TO_RIGHT -> return TextDirection.Ltr
                        Character.DIRECTIONALITY_RIGHT_TO_LEFT, Character.DIRECTIONALITY_RIGHT_TO_LEFT_ARABIC ->
                            return TextDirection.Rtl
                    }
                }
        }
    }
    return null
}

/** The text style in place, laid out left to right: for a Text that holds only an address, host or URL (#1449). */
@Composable
@ReadOnlyComposable
internal fun ltrDirection(): TextStyle = LocalTextStyle.current.copy(textDirection = TextDirection.Ltr)

/**
 * A clipboard that removes bidi controls from the text copied into it, so copying an isolated header line gives
 * the plain address (#1449). Reading is passed through.
 */
internal class BidiStrippingClipboard(
    private val inner: Clipboard,
) : Clipboard {
    override val nativeClipboard: NativeClipboard get() = inner.nativeClipboard

    override suspend fun getClipEntry(): ClipEntry? = inner.getClipEntry()

    override suspend fun setClipEntry(clipEntry: ClipEntry?) {
        inner.setClipEntry(clipEntry?.let(::stripped))
    }
}

/**
 * [entry] with the bidi controls dropped from each item's text and HTML. The description (label, MIME types, extras)
 * and any intent or URI are kept; an entry with nothing to drop is passed on as it is. The text goes on as plain
 * text: the copied lines are header and address lines, which carry no styling worth keeping.
 */
internal fun stripped(entry: ClipEntry): ClipEntry {
    val data = entry.clipData
    val items = (0 until data.itemCount).map { data.getItemAt(it) }
    if (items.none { it.hasBidiControls() }) return entry
    // The copy constructor leaves out the extras (such as EXTRA_IS_SENSITIVE), so they are set again.
    val description = ClipDescription(data.description)
    // setExtras copies its argument and throws on null, and a plain text copy has none.
    data.description.extras?.let { description.extras = it }
    val clean = ClipData(description, cleaned(items.first()))
    items.drop(1).forEach { clean.addItem(cleaned(it)) }
    return ClipEntry(clean)
}

private fun ClipData.Item.hasBidiControls(): Boolean =
    text?.any(::isBidiControl) == true || htmlText?.any(::isBidiControl) == true

private fun cleaned(item: ClipData.Item): ClipData.Item =
    if (!item.hasBidiControls()) {
        item
    } else {
        ClipData.Item(
            item.text?.toString()?.let(::withoutBidiControls),
            item.htmlText?.let(::withoutBidiControls),
            item.intent,
            item.uri,
        )
    }

/** [content] with a clipboard that drops bidi controls from what is copied out of it. */
@Composable
internal fun StripBidiOnCopy(content: @Composable () -> Unit) {
    val clipboard = LocalClipboard.current
    val stripping = remember(clipboard) { BidiStrippingClipboard(clipboard) }
    CompositionLocalProvider(LocalClipboard provides stripping, content = content)
}
