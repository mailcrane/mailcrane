package app.mailcrane.ui.message

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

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
}
