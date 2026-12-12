package app.mailcrane.ui.theme

import android.os.Build
import android.provider.Settings
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.AnimationSpec
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.MaterialExpressiveTheme
import androidx.compose.material3.MotionScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext

val LocalMailcraneExtendedColors =
    compositionLocalOf { MailcraneLightExtendedColors }

/** Whether wallpaper-based dynamic colour (Material You) exists on this device: Android 12+. */
val dynamicColorAvailable: Boolean get() = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun MailcraneTheme(
    darkTheme: Boolean = isSystemInDarkTheme(),
    dynamicColor: Boolean = false,
    content: @Composable () -> Unit,
) {
    val context = LocalContext.current
    val resolver = context.contentResolver
    // Reduced motion: the animator duration scale is 0.
    val reducedMotion =
        remember(resolver) {
            Settings.Global.getFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f
        }
    val target =
        when {
            // Wallpaper colours on Android 12+, when the user wants them; the brand colours otherwise.
            dynamicColor && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ->
                if (darkTheme) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
            darkTheme -> MailcraneDarkColors
            else -> MailcraneLightColors
        }
    val fade: AnimationSpec<Color> = if (reducedMotion) snap() else tween(THEME_FADE_MS)
    MaterialExpressiveTheme(
        // Switching theme fades the colours across instead of snapping in one frame (#339); with
        // animations off it snaps.
        colorScheme = animateColorScheme(target, fade),
        motionScheme = if (reducedMotion) MotionScheme.standard() else MotionScheme.expressive(),
    ) {
        CompositionLocalProvider(
            LocalMailcraneExtendedColors provides
                animateExtendedColors(
                    if (darkTheme) MailcraneDarkExtendedColors else MailcraneLightExtendedColors,
                    fade,
                ),
            content = content,
        )
    }
}

/** How long switching between light and dark takes. */
const val THEME_FADE_MS = 300

/** [target], each colour animated with [spec] whenever it changes, as the scheme's are (#2032 self-review). */
@Composable
fun animateExtendedColors(
    target: MailcraneExtendedColors,
    spec: AnimationSpec<Color>,
): MailcraneExtendedColors {
    @Composable
    fun Color.animated(): Color = animateColorAsState(this, spec, label = "theme").value
    return MailcraneExtendedColors(
        success = target.success.animated(),
        successContainer = target.successContainer.animated(),
        onSuccessContainer = target.onSuccessContainer.animated(),
        warningContainer = target.warningContainer.animated(),
        onWarningContainer = target.onWarningContainer.animated(),
        labels = target.labels.map { it.animated() },
    )
}

/** [target], each colour animated with [spec] whenever it changes. */
@Composable
fun animateColorScheme(
    target: ColorScheme,
    spec: AnimationSpec<Color>,
): ColorScheme {
    @Composable
    fun Color.animated(): Color = animateColorAsState(this, spec, label = "theme").value
    return target.copy(
        primary = target.primary.animated(),
        onPrimary = target.onPrimary.animated(),
        primaryContainer = target.primaryContainer.animated(),
        onPrimaryContainer = target.onPrimaryContainer.animated(),
        inversePrimary = target.inversePrimary.animated(),
        secondary = target.secondary.animated(),
        onSecondary = target.onSecondary.animated(),
        secondaryContainer = target.secondaryContainer.animated(),
        onSecondaryContainer = target.onSecondaryContainer.animated(),
        tertiary = target.tertiary.animated(),
        onTertiary = target.onTertiary.animated(),
        tertiaryContainer = target.tertiaryContainer.animated(),
        onTertiaryContainer = target.onTertiaryContainer.animated(),
        background = target.background.animated(),
        onBackground = target.onBackground.animated(),
        surface = target.surface.animated(),
        onSurface = target.onSurface.animated(),
        surfaceVariant = target.surfaceVariant.animated(),
        onSurfaceVariant = target.onSurfaceVariant.animated(),
        surfaceTint = target.surfaceTint.animated(),
        inverseSurface = target.inverseSurface.animated(),
        inverseOnSurface = target.inverseOnSurface.animated(),
        error = target.error.animated(),
        onError = target.onError.animated(),
        errorContainer = target.errorContainer.animated(),
        onErrorContainer = target.onErrorContainer.animated(),
        outline = target.outline.animated(),
        outlineVariant = target.outlineVariant.animated(),
        scrim = target.scrim.animated(),
        surfaceBright = target.surfaceBright.animated(),
        surfaceDim = target.surfaceDim.animated(),
        surfaceContainer = target.surfaceContainer.animated(),
        surfaceContainerHigh = target.surfaceContainerHigh.animated(),
        surfaceContainerHighest = target.surfaceContainerHighest.animated(),
        surfaceContainerLow = target.surfaceContainerLow.animated(),
        surfaceContainerLowest = target.surfaceContainerLowest.animated(),
    )
}
