package app.mailcrane.ui.message

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** #1361: the reply bar shows its labels only when all three labelled buttons fit side by side. */
class ReplyButtonTest {
    @Test
    fun labelsShowWhenAllThreeFit() {
        // Each button: 12 dp padding at each side, an 18 dp icon, an 8 dp gap and its label: 90 + 110 + 100.
        assertTrue(labelsFit(listOf(40.dp, 60.dp, 50.dp), maxWidth = 400.dp))
        assertTrue("exactly fits", labelsFit(listOf(40.dp, 60.dp, 50.dp), maxWidth = 300.dp))
        assertFalse("one dp short", labelsFit(listOf(40.dp, 60.dp, 50.dp), maxWidth = 299.dp))
    }

    @Test
    fun aShortLabelStillTakesAButtonsMinimumWidth() {
        // Each button is at least 58 dp wide however short its label: 3 x 58 = 174.
        assertTrue(labelsFit(listOf(5.dp, 5.dp, 5.dp), maxWidth = 174.dp))
        assertFalse(labelsFit(listOf(5.dp, 5.dp, 5.dp), maxWidth = 173.dp))
    }

    @Test
    fun oneLongLabelSwitchesTheWholeBar() {
        assertFalse(labelsFit(listOf(40.dp, 250.dp, 50.dp), maxWidth = 360.dp))
    }
}
