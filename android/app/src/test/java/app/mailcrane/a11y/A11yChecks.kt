package app.mailcrane.a11y

import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import app.mailcrane.ui.folders.ShownAddressLayout
import java.text.BreakIterator

/** The smallest touch target allowed, per Material and WCAG 2.2 target size guidance (M6-01). */
val MIN_TOUCH = 48.dp

/** What a node says to TalkBack, or null when it says nothing. */
private fun SemanticsNode.label(): String? {
    val c = config
    val parts =
        listOfNotNull(
            c.getOrNull(SemanticsProperties.ContentDescription)?.joinToString(" "),
            c.getOrNull(SemanticsProperties.Text)?.joinToString(" ") { it.text },
            c.getOrNull(SemanticsProperties.EditableText)?.text,
            c.getOrNull(SemanticsProperties.StateDescription),
        ).filter { it.isNotBlank() }
    return parts.joinToString(" ").ifBlank { null }
}

private fun SemanticsNode.describe(): String {
    val tag = config.getOrNull(SemanticsProperties.TestTag)
    val b = boundsInRoot
    return (tag?.let { "tag=$it " } ?: "") + "label=${label()} at (${b.left},${b.top} ${b.width}x${b.height})"
}

private fun SemanticsNode.all(): List<SemanticsNode> = listOf(this) + children.flatMap { it.all() }

/**
 * Checks the screen as TalkBack sees it (the merged semantics tree) and fails with every problem at
 * once:
 * - every clickable control has a label (text, content description or state);
 * - every clickable control's touch area is at least [MIN_TOUCH] in both directions;
 * - there is at least one heading, unless [needsHeading] is false;
 * - no text is cut off vertically (its layout overflows its height), which large font sizes cause, unless it ends
 *   in an ellipsis on purpose (#1106);
 * - no text is clipped sideways, unless it ends in an ellipsis on purpose (#1050);
 * - no line breaks inside a word ([brokenWords]), which a squeezed layout causes at large text (#995, #728).
 *
 * [known] lists problems already filed, as reported, to leave out until their fix lands. Returns the ones that
 * were found, so a caller can tell when one has gone and can be removed (#1048 review).
 */
fun ComposeContentTestRule.assertAccessible(
    screen: String,
    needsHeading: Boolean = true,
    known: Set<String> = emptySet(),
): Set<String> {
    val root = onRoot().fetchSemanticsNode()
    val density: Density = this.density
    val minPx = with(density) { MIN_TOUCH.toPx() }
    val problems = mutableListOf<String>()
    val nodes = root.all()
    for (node in nodes) {
        val c = node.config
        val clickable = c.contains(SemanticsActions.OnClick) || c.contains(SemanticsActions.OnLongClick)
        if (clickable) {
            if (node.label() == null) problems += "unlabelled control: ${node.describe()}"
            // The control's own size, unclipped (so one scrolled out of view still counts): its
            // layout element's full size, which includes Material's minimum interactive size padding
            // around a 40 dp IconButton. Not touchBoundsInRoot: Compose stretches every small pointer
            // target's touch area to 48 dp, which would hide a genuinely small control.
            val w = maxOf(node.size.width, node.layoutInfo.width).toFloat()
            val h = maxOf(node.size.height, node.layoutInfo.height).toFloat()
            // Half a pixel of slack for rounding.
            if (w + 0.5f < minPx || h + 0.5f < minPx) {
                problems += "touch target under 48dp (${w}x${h}px): ${node.describe()}"
            }
        }
        val layouts = mutableListOf<TextLayoutResult>()
        c.getOrNull(SemanticsActions.GetTextLayoutResult)?.action?.invoke(layouts)
        // An account address keeps its layout apart from its plain-text semantics (#1338).
        c.getOrNull(ShownAddressLayout)?.invoke()?.let(layouts::add)
        if (layouts.any(::cutOff)) problems += "text cut off: ${node.describe()}"
        // Clipped sideways (#1050). An ellipsis is on purpose (one-line subjects and senders) and isn't counted in
        // either direction.
        if (layouts.any(::clippedSideways)) {
            problems += "text clipped sideways: ${node.describe()}"
        }
        for (broken in layouts.flatMap(::brokenWords)) {
            problems += "word broken across lines: \"$broken\" in ${node.describe()}"
        }
    }
    if (needsHeading && nodes.none { it.config.contains(SemanticsProperties.Heading) }) {
        problems += "no heading on the screen"
    }
    // Problems already filed, each named with its issue where it is passed in: exact matches only, so anything
    // new on the same screen still fails (#1048).
    val matched = known.filterTo(mutableSetOf()) { it in problems }
    problems.removeAll { it in known }
    if (problems.isNotEmpty()) {
        throw AssertionError("$screen has accessibility problems:\n" + problems.joinToString("\n") { "  - $it" })
    }
    return matched
}

/** A token this long, or address- or URL-like, may break anywhere: it can't fit a narrow line anyway. */
private const val LONG_TOKEN = 18

/**
 * Whether [token] may break anywhere: long, or address- or URL-like inside. Punctuation at either end isn't part
 * of it, so a sentence's last word ("hidden.") or a label's ("Note:") is still a word (#1048 review).
 */
private fun mayBreakAnywhere(token: String): Boolean {
    val core = token.trim { !it.isLetterOrDigit() }
    return core.length > LONG_TOKEN || core.any { it in "/@.:_" }
}

/**
 * The words of [layout] broken across lines (#995, #728): every line but the last must end where the Unicode
 * line-breaking rules allow a break (whitespace, a hyphen or dash, a zero-width space, between ideographs:
 * [BreakIterator.getLineInstance]) or after a soft hyphen, unless the word it cuts may break anywhere
 * ([mayBreakAnywhere]: a long address or link). Each found as the cut word with `|` where it breaks.
 */
internal fun brokenWords(layout: TextLayoutResult): List<String> {
    val text = layout.layoutInput.text.text
    val breaks = BreakIterator.getLineInstance().apply { setText(text) }
    val found = mutableListOf<String>()
    for (line in 0 until layout.lineCount - 1) {
        val end = layout.getLineEnd(line)
        if (end <= 0 || end >= text.length) continue
        if (breaks.isBoundary(end) || text[end - 1] == SOFT_HYPHEN) continue
        var start = end
        while (start > 0 && !text[start - 1].isWhitespace()) start--
        var stop = end
        while (stop < text.length && !text[stop].isWhitespace()) stop++
        val word = text.substring(start, stop)
        if (!mayBreakAnywhere(word)) found += text.substring(start, end) + "|" + text.substring(end, stop)
    }
    return found
}

private const val SOFT_HYPHEN = '\u00AD'

/**
 * Whether [layout] is cut off vertically: more lines than fit its height or its `maxLines`. Text that ends in an
 * ellipsis on purpose (a one-line title, #340) passes on its `maxLines`, since Compose reports `didOverflowHeight` for
 * it too, but not when its lines are taller than its box: then the shown line itself is clipped (#1084's compose
 * title in the old fixed-height bar, #1106 review).
 */
internal fun cutOff(layout: TextLayoutResult): Boolean =
    layout.didOverflowHeight &&
        (
            layout.layoutInput.overflow !in ELLIPSES ||
                layout.size.height + 0.5f < layout.multiParagraph.height
        )

/** Every way text ends in an ellipsis on purpose, at its end, start or middle (#1106 review). */
private val ELLIPSES = setOf(TextOverflow.Ellipsis, TextOverflow.StartEllipsis, TextOverflow.MiddleEllipsis)

/**
 * Whether [layout] is clipped sideways (#1050): one unwrapped line (`softWrap = false`) wider than the text's own box,
 * with `Clip` overflow. Measured by the text's own width (its max intrinsic width), not `didOverflowWidth` or the
 * laid-out lines, which a test's layout result can report against the full width it was offered.
 */
internal fun clippedSideways(layout: TextLayoutResult): Boolean =
    !layout.layoutInput.softWrap &&
        layout.layoutInput.overflow == TextOverflow.Clip &&
        layout.multiParagraph.intrinsics.maxIntrinsicWidth > layout.size.width + 0.5f
