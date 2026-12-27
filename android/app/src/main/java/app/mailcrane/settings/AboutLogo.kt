package app.mailcrane.settings

import android.content.Context
import android.provider.Settings
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.SemanticsPropertyKey
import androidx.compose.ui.semantics.SemanticsPropertyReceiver
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.ui.brand.CraneMark
import kotlinx.coroutines.launch

/**
 * Counts taps on the About screen's logo (#1060): [TAPS] taps in a row, each at most [MAX_GAP_MS] after the one
 * before, start the fold. A longer pause starts the count again. Plain state: nothing is stored.
 */
internal class LogoTapCounter {
    private var count = 0
    private var lastTapMs = 0L

    /** Records a tap at [nowMs]; true when it is the [TAPS]th in a row, and then the count starts again. */
    fun tap(nowMs: Long): Boolean {
        val gap = nowMs - lastTapMs
        count = if (count > 0 && gap in 0..MAX_GAP_MS) count + 1 else 1
        lastTapMs = nowMs
        if (count < TAPS) return false
        count = 0
        return true
    }

    companion object {
        const val TAPS = 7
        const val MAX_GAP_MS = 500L
    }
}

/** How long the whole fold takes, all [app.mailcrane.ui.brand.CRANE_FOLD_FRAMES] folds together. */
internal const val CRANE_FOLD_MS = 2500

/** True while the logo is folding: for tests only, TalkBack doesn't read it. */
internal val CraneFolding = SemanticsPropertyKey<Boolean>("CraneFolding")
private var SemanticsPropertyReceiver.craneFolding by CraneFolding

/** Reduced motion: the animator duration scale is 0 (the check `MailcraneTheme` makes). */
private fun animationsOff(context: Context): Boolean =
    Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f

/**
 * The About screen's logo (#1060). Seven quick taps fold a paper crane from a flat sheet, with a light haptic as
 * the last fold lands. Taps while it folds are ignored, and with animations off nothing moves. The logo is
 * decorative: TalkBack reads the app's name, not a button, and doesn't announce the fold.
 */
@Composable
internal fun AboutLogo(modifier: Modifier = Modifier) {
    val context = LocalContext.current
    val haptics = LocalHapticFeedback.current
    val scope = rememberCoroutineScope()
    val counter = remember { LogoTapCounter() }
    val progress = remember { Animatable(1f) }
    var folding by remember { mutableStateOf(false) }
    val onTap by rememberUpdatedState { nowMs: Long ->
        // Taps while it folds don't count; the settings are read only on the seventh tap.
        if (!folding && counter.tap(nowMs) && !animationsOff(context)) {
            folding = true
            scope.launch {
                try {
                    progress.snapTo(0f)
                    progress.animateTo(1f, tween(CRANE_FOLD_MS, easing = LinearEasing))
                    haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                } finally {
                    folding = false
                }
            }
        }
    }
    val name = stringResource(R.string.app_name)
    Box(modifier.fillMaxWidth().padding(top = 24.dp, bottom = 8.dp), contentAlignment = Alignment.Center) {
        CraneMark(
            progress = progress.value,
            modifier =
                Modifier
                    .size(width = 120.dp, height = 91.dp)
                    .testTag("about_logo")
                    .semantics {
                        contentDescription = name
                        craneFolding = folding
                    }.pointerInput(Unit) {
                        awaitEachGesture {
                            awaitFirstDown(requireUnconsumed = false)
                            val up = waitForUpOrCancellation() ?: return@awaitEachGesture
                            onTap(up.uptimeMillis)
                        }
                    },
        )
    }
}
