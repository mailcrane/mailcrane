package app.mailcrane

import android.util.Log
import androidx.compose.runtime.MutableState
import app.mailcrane.core.CoreLog
import kotlin.properties.ReadWriteProperty
import kotlin.reflect.KProperty

/**
 * Debug builds only: what moved the mailbox between the list, a conversation and a message, to find the path
 * behind #781 (#828). Logs ids and reasons only, never subjects, names or addresses (AGENTS.md §4.4). Each
 * change carries a stack trace, which names the exact code that made it. Filter logcat on "mailcrane" and
 * "nav:".
 */
object NavLog {
    /**
     * [state] as a property whose changes are logged as "[name] old → new", with [id] picking what may be
     * logged (an id, never a title).
     */
    fun <T> logged(
        state: MutableState<T>,
        name: String,
        id: (T) -> Any?,
    ): ReadWriteProperty<Any?, T> =
        object : ReadWriteProperty<Any?, T> {
            override fun getValue(
                thisRef: Any?,
                property: KProperty<*>,
            ): T = state.value

            override fun setValue(
                thisRef: Any?,
                property: KProperty<*>,
                value: T,
            ) {
                if (BuildConfig.DEBUG && state.value != value) {
                    val line = "nav: $name ${id(state.value)} -> ${id(value)}"
                    runCatching { Log.i(CoreLog.TAG, line, Throwable("set here")) }
                }
                state.value = value
            }
        }

    /** A navigation event with its reason: ids and counts only. */
    fun event(line: String) {
        if (!BuildConfig.DEBUG) return
        runCatching { Log.i(CoreLog.TAG, "nav: $line") }
    }
}
