package app.mailcrane.ui.brand

import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.foundation.Canvas
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.lerp
import kotlin.math.floor
import kotlin.math.min

/** The part of the crane's 100-unit grid the mark shows: the crane (y 8..76) and the flat sheet (y 10..74). */
internal const val CRANE_VIEW_TOP = 4f
internal const val CRANE_VIEW_WIDTH = 100f
internal const val CRANE_VIEW_HEIGHT = 76f

/** The crane's three facet colours, from the theme's primary, as design/build.py's "color" variant. */
internal data class CraneColors(
    val front: Color,
    val back: Color,
    val keel: Color,
) {
    fun of(role: CraneRole): Color =
        when (role) {
            CraneRole.FRONT -> front
            CraneRole.BACK -> back
            CraneRole.KEEL -> keel
        }
}

/** Front in [primary], the far side lighter, the keel's fold darker; light and dark follow the theme. */
internal fun craneColors(primary: Color): CraneColors =
    CraneColors(
        front = primary,
        back = primary.copy(alpha = 0.55f),
        keel = lerp(primary, Color.Black, 0.3f),
    )

/**
 * The facets' triangles at [progress] (#1060): 0 is the flat sheet, 1 the crane, as [CRANE_FOLD_FRAMES] holds
 * them. Each fold takes an equal share of the progress and eases in and out; 1 returns the last frame itself.
 */
internal fun craneFacets(progress: Float): FloatArray {
    val frames = CRANE_FOLD_FRAMES
    val folds = frames.size - 1
    if (folds < 1 || progress.isNaN() || progress >= 1f) return frames.last().copyOf()
    if (progress <= 0f) return frames.first().copyOf()
    val position = progress * folds
    val fold = floor(position).toInt().coerceIn(0, folds - 1)
    val t = FastOutSlowInEasing.transform((position - fold).coerceIn(0f, 1f))
    val from = frames[fold]
    val to = frames[fold + 1]
    return FloatArray(from.size) { i -> from[i] + (to[i] - from[i]) * t }
}

/**
 * The crane mark, drawn in vector at [progress] through the fold (1, the default, is the logo). Decorative: it
 * has no semantics of its own, so the caller gives it a content description.
 */
@Composable
internal fun CraneMark(
    modifier: Modifier = Modifier,
    progress: Float = 1f,
) {
    val colors = craneColors(MaterialTheme.colorScheme.primary)
    val path = remember { Path() }
    Canvas(modifier) {
        val points = craneFacets(progress)
        val scale = min(size.width / CRANE_VIEW_WIDTH, size.height / CRANE_VIEW_HEIGHT)
        val left = (size.width - CRANE_VIEW_WIDTH * scale) / 2f
        val top = (size.height - CRANE_VIEW_HEIGHT * scale) / 2f - CRANE_VIEW_TOP * scale
        CRANE_ROLES.forEachIndexed { facet, role ->
            val at = facet * 6
            if (at + 5 >= points.size) return@forEachIndexed
            path.reset()
            path.moveTo(left + points[at] * scale, top + points[at + 1] * scale)
            path.lineTo(left + points[at + 2] * scale, top + points[at + 3] * scale)
            path.lineTo(left + points[at + 4] * scale, top + points[at + 5] * scale)
            path.close()
            drawPath(path, colors.of(role))
        }
    }
}
