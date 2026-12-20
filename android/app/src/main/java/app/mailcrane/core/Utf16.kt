package app.mailcrane.core

/**
 * Text from another app is checked here before it goes to the core (#2559). Java strings are UTF-16 and may hold a
 * lone surrogate; UniFFI encodes every string to UTF-8 with an encoder that reports malformed input, so one lone
 * surrogate throws `CharacterCodingException`, which no caller expects, and the app dies.
 *
 * This says whether [text] encodes to UTF-8 as it is: every surrogate in it is half of a pair.
 */
fun isWellFormedUtf16(text: String): Boolean = firstLoneSurrogate(text) < 0

/** [text] with each lone surrogate replaced by U+FFFD, as a UTF-8 decoder shows a bad byte; pairs are kept. */
fun wellFormedUtf16(text: String): String {
    var i = firstLoneSurrogate(text)
    if (i < 0) return text
    val out = StringBuilder(text.length).append(text, 0, i)
    while (i < text.length) {
        val c = text[i]
        if (c.isHighSurrogate() && i + 1 < text.length && text[i + 1].isLowSurrogate()) {
            out.append(c).append(text[i + 1])
            i += 2
        } else {
            out.append(if (c.isSurrogate()) '\uFFFD' else c)
            i++
        }
    }
    return out.toString()
}

/**
 * The draft with every field the user typed or pasted made well formed (#2571): recipients, subject, body and rich
 * text. The core's wrappers call this before saving, sending or queueing it, so a pasted lone surrogate can't crash
 * the autosave.
 */
fun ComposeDraft.wellFormed(): ComposeDraft =
    copy(
        to = to.map(::wellFormedUtf16),
        cc = cc.map(::wellFormedUtf16),
        bcc = bcc.map(::wellFormedUtf16),
        subject = wellFormedUtf16(subject),
        bodyText = wellFormedUtf16(bodyText),
        rich = rich?.wellFormed(),
    )

/** The rich text with each span's text and link made well formed (#2571). */
fun RichDoc.wellFormed(): RichDoc {
    fun List<RichSpan>.clean() =
        map { it.copy(text = wellFormedUtf16(it.text), link = it.link?.let(::wellFormedUtf16)) }
    return RichDoc(
        blocks.map {
            when (it) {
                is RichBlock.Paragraph -> RichBlock.Paragraph(it.spans.clean())
                is RichBlock.BulletList -> RichBlock.BulletList(it.items.map { item -> item.clean() })
                is RichBlock.NumberedList -> RichBlock.NumberedList(it.items.map { item -> item.clean() })
            }
        },
    )
}

/** The rule with its name and every condition's text made well formed (#2580). */
fun RuleInput.wellFormed(): RuleInput =
    copy(
        name = wellFormedUtf16(name),
        conditions =
            conditions.map {
                when (it) {
                    is RuleConditionInfo.From -> RuleConditionInfo.From(wellFormedUtf16(it.text))
                    is RuleConditionInfo.ToOrCc -> RuleConditionInfo.ToOrCc(wellFormedUtf16(it.text))
                    is RuleConditionInfo.Subject -> RuleConditionInfo.Subject(wellFormedUtf16(it.text))
                    is RuleConditionInfo.ListId -> RuleConditionInfo.ListId(wellFormedUtf16(it.id))
                    else -> it
                }
            },
    )

/** The index of the first surrogate in [text] that isn't half of a pair, or -1. */
private fun firstLoneSurrogate(text: String): Int {
    var i = 0
    while (i < text.length) {
        val c = text[i]
        if (c.isHighSurrogate() && i + 1 < text.length && text[i + 1].isLowSurrogate()) {
            i += 2
        } else if (c.isSurrogate()) {
            return i
        } else {
            i++
        }
    }
    return -1
}
