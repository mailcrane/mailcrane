package app.mailcrane.ui.components

import androidx.compose.animation.core.AnimationState
import androidx.compose.animation.core.DecayAnimationSpec
import androidx.compose.animation.core.animateDecay
import androidx.compose.animation.rememberSplineBasedDecay
import androidx.compose.foundation.gestures.FlingBehavior
import androidx.compose.foundation.gestures.ScrollScope
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.withContext
import kotlin.math.abs

/**
 * How slow a fling may get before it ends (#905): about 6 mm/s, or 2 px a frame on a density-3 screen at 60 Hz
 * (under a pixel a frame only at about 1.5x). Slow enough to look stopped, so the next tap should open the row
 * under it; tune it on a high-density device, where the cut is the most visible.
 */
internal val FLING_STOP_SPEED = 40.dp

/**
 * A list's fling that ends once it looks stopped (#905). While a fling runs, Compose lets a tap only stop it
 * (so a fast scroll can be caught without opening anything), and the default decay keeps "running" for a
 * few hundred milliseconds after it stops visibly moving: a tap then did nothing, and only the second tap
 * opened the row. This ends the fling below [FLING_STOP_SPEED] instead, so that tap clicks; a tap on a
 * fling still moving fast only stops it, as before.
 *
 * For every scrolling list with tappable rows: `LazyColumn(flingBehavior = tapThroughFling())`, or
 * `Modifier.verticalScroll(state, flingBehavior = tapThroughFling())`.
 */
@Composable
fun tapThroughFling(): FlingBehavior {
    val decay = rememberSplineBasedDecay<Float>()
    val density = LocalDensity.current
    return remember(decay, density) { TapThroughFling(decay, with(density) { FLING_STOP_SPEED.toPx() }) }
}

/** The default fling (a spline decay, as `ScrollableDefaults.flingBehavior()`), ended below [stopSpeed] px/s. */
internal class TapThroughFling(
    private val decay: DecayAnimationSpec<Float>,
    private val stopSpeed: Float,
) : FlingBehavior {
    override suspend fun ScrollScope.performFling(initialVelocity: Float): Float {
        // Too slow to fling: handed on unconsumed, to overscroll or a nested-scroll parent, as the default does.
        if (abs(initialVelocity) <= stopSpeed) return initialVelocity
        var left = initialVelocity
        var last = 0f
        // At scale 1 whatever the system's animator scale: with "Remove animations" on, a decay at scale 0
        // jumps to its end in one frame. Compose's own fling does the same (#924 review).
        withContext(FullSpeed) {
            AnimationState(initialValue = 0f, initialVelocity = initialVelocity).animateDecay(decay) {
                val delta = value - last
                val consumed = scrollBy(delta)
                last = value
                left = velocity
                when {
                    // Hit an end: what's left goes to the overscroll effect, as the default does.
                    abs(delta - consumed) > 0.5f -> cancelAnimation()
                    // Looks stopped: end it, with nothing left over.
                    abs(velocity) < stopSpeed -> {
                        left = 0f
                        cancelAnimation()
                    }
                }
            }
        }
        return left
    }
}

/** Animations at full speed, whatever the system's animator duration scale. */
private object FullSpeed : MotionDurationScale {
    override val scaleFactor: Float = 1f
}
