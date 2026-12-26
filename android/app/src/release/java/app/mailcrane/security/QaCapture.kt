package app.mailcrane.security

import android.content.Context

/** The release build never lifts FLAG_SECURE for the QA switch (#2886): no file read, nothing to turn on. */
@Suppress("UNUSED_PARAMETER")
object QaCapture {
    fun allowed(context: Context): Boolean = false
}
