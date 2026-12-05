package app.mailcrane.ui.theme

import android.app.UiModeManager
import android.content.Context
import android.os.Build
import android.util.Log
import androidx.annotation.RequiresApi
import app.mailcrane.settings.ThemeMode

/**
 * Mirrors the in-app Light/Dark/System choice to the system with `UiModeManager.setApplicationNightMode`
 * (API 31+), so the launch window and splash screen the system draws before any app code runs follow it too
 * (#1178). Below API 31 it does nothing: the launch window then follows the system's night mode only.
 *
 * The call changes the app's `uiMode`, which recreates a visible activity and would cut off the theme fade
 * (#412), so callers mirror only when the activity goes to the background. It skips a call
 * when the mode is the one mirrored last. [applyNightMode] and the last-mirrored store are injected so a test
 * needs no device.
 */
class LaunchThemeMirror(
    private val lastMirrored: () -> Int?,
    private val storeMirrored: (Int) -> Unit,
    private val applyNightMode: (Int) -> Boolean,
) {
    /** Sets the system's night mode for this app from [mode], unless it already is. Never throws. */
    fun mirror(mode: ThemeMode) {
        val night = nightModeFor(mode)
        try {
            if (lastMirrored() == night) return
            // Only a mode the system took is recorded: below API 31 nothing is applied, so after an update to
            // API 31+ the choice is still mirrored once.
            if (applyNightMode(night)) storeMirrored(night)
        } catch (e: Exception) {
            // An odd OEM build: the launch window keeps following the system, and a start goes on.
            Log.w(TAG, "could not mirror the theme to the system", e)
        }
    }

    /**
     * Clears a Light or Dark override at once when the user picks System. On API 31+ the app's configuration,
     * which `isSystemInDarkTheme()` and the process's resources read, carries the override until it is lifted,
     * so System would keep showing the old theme until the next onStop. This is the one mirror done while the
     * activity is visible: the pick changes the theme anyway, so the recreate costs nothing. Does nothing when
     * nothing was mirrored, or the last mirror was already System, so a first start isn't recreated.
     */
    fun mirrorSystemChoiceNow(mode: ThemeMode) {
        if (mode != ThemeMode.SYSTEM) return
        val last =
            try {
                lastMirrored()
            } catch (e: Exception) {
                Log.w(TAG, "could not read the last mirrored mode", e)
                null
            }
        if (last == UiModeManager.MODE_NIGHT_YES || last == UiModeManager.MODE_NIGHT_NO) mirror(mode)
    }

    companion object {
        private const val TAG = "LaunchThemeMirror"
        private const val PREFS = "launch_theme_mirror"
        private const val KEY_LAST = "last_night_mode"

        /** `UiModeManager.MODE_NIGHT_AUTO` (0), `MODE_NIGHT_NO` (1) or `MODE_NIGHT_YES` (2). */
        fun nightModeFor(mode: ThemeMode): Int =
            when (mode) {
                ThemeMode.SYSTEM -> UiModeManager.MODE_NIGHT_AUTO
                ThemeMode.LIGHT -> UiModeManager.MODE_NIGHT_NO
                ThemeMode.DARK -> UiModeManager.MODE_NIGHT_YES
            }

        /** The mirror for the real system; a no-op below API 31. */
        fun forContext(context: Context): LaunchThemeMirror {
            val app = context.applicationContext
            val prefs = app.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            return LaunchThemeMirror(
                lastMirrored = { if (prefs.contains(KEY_LAST)) prefs.getInt(KEY_LAST, 0) else null },
                storeMirrored = { prefs.edit().putInt(KEY_LAST, it).apply() },
                applyNightMode = { night ->
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) setNightMode(app, night) else false
                },
            )
        }

        @RequiresApi(Build.VERSION_CODES.S)
        private fun setNightMode(
            context: Context,
            night: Int,
        ): Boolean {
            val manager = context.getSystemService(UiModeManager::class.java) ?: return false
            manager.setApplicationNightMode(night)
            return true
        }
    }
}
