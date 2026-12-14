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
 * blank address the name alone, and both blank give "".
 */
internal fun addressLabel(
    name: String,
    email: String,
): String {
    // A name with nothing visible (only bidi controls, ZWSP, a word joiner and the like) counts as no name, so
    // the address shows rather than an empty isolate (#2288). The address keeps the bidi-control check.
    val hasName = hasVisibleCharacter(name)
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
 * [name] as it shows on its own: [withoutNameReordering], and empty when nothing visible is left ([hasVisibleCharacter]):
 * only white space, direction marks, ZWSP, joiners and other format characters. The core sends a name of white space
 * and marks as no name (#1775), and one of other invisible characters shows the same way (#2288), so it reads as
 * "Not set" or the address rather than as a blank title or an empty chip.
 */
internal fun shownName(name: String): String = withoutNameReordering(name).takeIf(::hasVisibleCharacter).orEmpty()

/**
 * Whether [text] has a character that draws something: one that isn't white space, a control (Cc) or a format
 * character (Cf: the direction marks and controls, ZWSP, ZWNJ, ZWJ, the word joiner and invisible operators
 * U+2060-U+2064, BOM, soft hyphen, the tags from U+E0001), a combining mark with nothing to combine with (Mn: the
 * variation selectors, CGJ U+034F), or a letter that draws as blank (the Hangul fillers, the Braille blank U+2800). A
 * combining mark after a letter is part of that letter, which is visible. Read by code point, so a supplementary-plane format
 * character counts too; a lone surrogate is kept as visible, since it draws as a replacement box. U+180E is listed on
 * its own: it was a space separator before Unicode 6.3, and an older runtime's tables may still say so (#2288).
 */
internal fun hasVisibleCharacter(text: String): Boolean = text.codePoints().anyMatch { !isInvisible(it) }

private fun isInvisible(c: Int): Boolean =
    Character.isWhitespace(c) ||
        Character.isSpaceChar(c) ||
        c == 0x180E ||
        c in BLANK_LOOKING ||
        Character.getType(c).let {
            it == Character.FORMAT.toInt() ||
                it == Character.CONTROL.toInt() ||
                // A combining mark draws nothing without a letter to sit on: variation selectors, CGJ and the like.
                it == Character.NON_SPACING_MARK.toInt()
        }

/** Letters and symbols that draw as blank space: the Hangul fillers and the Braille blank (#2288 review). */
private val BLANK_LOOKING = setOf(0x115F, 0x1160, 0x3164, 0xFFA0, 0x2800)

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
