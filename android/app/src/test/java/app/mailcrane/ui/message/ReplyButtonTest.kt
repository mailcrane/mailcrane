package app.mailcrane.ui.message

import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.Locale

/** #1050: a reply button too wide for the bar stacks its icon above its label; one that fits stays a row. */
class ReplyButtonTest {
    @Test
    fun aLabelThatFitsBesideItsIconStaysARow() {
        assertFalse(stacksIcon(labelWidth = 60.dp, maxWidth = 200.dp))
        // Exactly fitting: 74 + 18 + 8 = 100.
        assertFalse(stacksIcon(labelWidth = 74.dp, maxWidth = 100.dp))
    }

    @Test
    fun aLabelTooWideBesideItsIconStacks() {
        assertTrue(stacksIcon(labelWidth = 75.dp, maxWidth = 100.dp))
        assertTrue(stacksIcon(labelWidth = 130.dp, maxWidth = 104.dp))
    }

    /** #1127 self-review: a label is measured where Text may wrap it, not only at an ASCII space. */
    @Test
    fun aLabelSplitsWhereALineMayBreak() {
        assertEquals(listOf("Allen", "antworten"), unbreakable("Allen antworten", Locale.GERMAN))
        assertEquals(listOf("Weiter-", "leiten"), unbreakable("Weiter-leiten", Locale.GERMAN))
        assertEquals(listOf("Forward"), unbreakable("Forward", Locale.ENGLISH))
        // Japanese breaks between characters: no piece is the whole label.
        assertTrue(unbreakable("全員に返信", Locale.JAPANESE).size > 1)
    }

    /** #1127 self-review: the largest size at which every piece fits, so a phrase wraps rather than being cut. */
    @Test
    fun aLabelShrinksOnlyUntilItsWidestPieceFits() {
        // A piece 10 px wide per sp.
        val widest = { size: TextUnit -> (size.value * 10).toInt() }
        assertEquals("fits at full size", 14.sp, labelFontSize(14.sp, 140, widest))
        assertEquals("one sp step at a time", 12.sp, labelFontSize(14.sp, 125, widest))
        assertEquals("down to 10 sp", 10.sp, labelFontSize(14.sp, 100, widest))
        assertNull("too wide even at 10 sp: shortened", labelFontSize(14.sp, 99, widest))
        assertEquals("not in sp: kept when it fits", 1.em, labelFontSize(1.em, 20, widest))
        assertNull("not in sp and too wide", labelFontSize(1.em, 5, widest))
    }
}
