package app.mailcrane.widget

import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

class WidgetUpdaterTest {
    @Test
    fun aFirstHiddenValueRedrawsTheWidget() =
        runTest {
            // #2724 review: an earlier process drew the widget with senders and subjects; the settings file
            // can't be read now, so the first value is "hidden" and must redraw it at once.
            assertEquals(listOf(true), contentRedraws(flowOf(true)).toList())
        }

    @Test
    fun aFirstShownValueDoesNotRedraw() =
        runTest {
            assertEquals(emptyList<Boolean>(), contentRedraws(flowOf(false)).toList())
        }

    @Test
    fun everyChangeAfterTheFirstRedrawsOnce() =
        runTest {
            assertEquals(listOf(true, false), contentRedraws(flowOf(false, false, true, true, false)).toList())
            assertEquals(listOf(true, false, true), contentRedraws(flowOf(true, true, false, true)).toList())
        }
}
