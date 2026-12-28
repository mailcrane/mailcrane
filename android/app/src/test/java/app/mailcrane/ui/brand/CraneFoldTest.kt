package app.mailcrane.ui.brand

import androidx.compose.ui.graphics.Color
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.abs

/**
 * The fold's keyframes (#1060), checked against design/crane_fold.py's FACETS as written there (the logo's source
 * of truth), not against values the Kotlin computes.
 */
class CraneFoldTest {
    /** FACETS from design/crane_fold.py, copied by hand: far wing, near wing, tail, neck, head, body, keel. */
    private val facets =
        listOf(
            floatArrayOf(48f, 58f, 66f, 58f, 74f, 16f),
            floatArrayOf(34f, 58f, 60f, 58f, 44f, 8f),
            floatArrayOf(58f, 58f, 70f, 58f, 96f, 30f),
            floatArrayOf(42f, 58f, 32f, 58f, 14f, 26f),
            floatArrayOf(14f, 26f, 4f, 33f, 19f, 31f),
            floatArrayOf(28f, 58f, 72f, 58f, 50f, 76f),
            floatArrayOf(50f, 58f, 72f, 58f, 50f, 76f),
        ).reduce { all, next -> all + next }
    private val roles =
        listOf(
            CraneRole.BACK,
            CraneRole.FRONT,
            CraneRole.BACK,
            CraneRole.FRONT,
            CraneRole.FRONT,
            CraneRole.FRONT,
            CraneRole.KEEL,
        )

    private fun area(
        p: FloatArray,
        facet: Int,
    ): Float {
        val i = facet * 6
        return abs((p[i + 2] - p[i]) * (p[i + 5] - p[i + 1]) - (p[i + 4] - p[i]) * (p[i + 3] - p[i + 1])) / 2f
    }

    @Test
    fun theFoldEndsOnTheLogoExactly() {
        assertArrayEquals(facets, craneFacets(1f), 0f)
        assertArrayEquals(facets, CRANE_FOLD_FRAMES.last(), 0f)
        assertEquals(roles, CRANE_ROLES)
    }

    @Test
    fun itStartsFromAFlatSquareSheet() {
        val sheet = craneFacets(0f)
        assertArrayEquals(CRANE_FOLD_FRAMES.first(), sheet, 0f)
        // Every point lies on the 64-unit square around the crane's centre, and the triangles tile it.
        for (i in sheet.indices step 2) {
            assertTrue("x ${sheet[i]}", sheet[i] in 18f..82f)
            assertTrue("y ${sheet[i + 1]}", sheet[i + 1] in 10f..74f)
        }
        assertEquals(64f * 64f, (0 until 7).sumOf { area(sheet, it).toDouble() }.toFloat(), 0.01f)
    }

    @Test
    fun fiveToSevenFoldsOfSevenTriangles() {
        assertTrue(CRANE_FOLD_FRAMES.size - 1 in 5..7)
        for (frame in CRANE_FOLD_FRAMES) assertEquals(7 * 6, frame.size)
    }

    @Test
    fun eachFoldStepLandsOnItsKeyframe() {
        val folds = CRANE_FOLD_FRAMES.size - 1
        for (k in 0..folds) {
            assertArrayEquals("fold $k", CRANE_FOLD_FRAMES[k], craneFacets(k.toFloat() / folds), 1e-3f)
        }
    }

    @Test
    fun progressOutsideTheRangeIsClamped() {
        assertArrayEquals(facets, craneFacets(1.5f), 0f)
        assertArrayEquals(facets, craneFacets(Float.NaN), 0f)
        assertArrayEquals(CRANE_FOLD_FRAMES.first(), craneFacets(-1f), 0f)
    }

    @Test
    fun theColoursFollowTheThemesPrimary() {
        val primary = Color(0xFF2B57D9)
        val colors = craneColors(primary)
        assertEquals(primary, colors.of(CraneRole.FRONT))
        assertEquals(primary.copy(alpha = 0.55f), colors.of(CraneRole.BACK))
        assertTrue(colors.of(CraneRole.KEEL).red < primary.red)
    }
}
