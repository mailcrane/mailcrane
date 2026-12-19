package app.mailcrane.oauth

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.os.Bundle
import app.mailcrane.MainActivity
import app.mailcrane.core.OAuthFailure
import app.mailcrane.core.oauthComplete
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

/**
 * Receives the browser's redirect after sign-in (M3-01) and hands it to the core, which checks
 * `state` before anything else and exchanges the code. It must be exported for the browser to
 * reach it, so it trusts nothing in the intent: a forged redirect has no matching sign-in and is
 * refused without any request. Shows nothing and finishes at once.
 *
 * It brings the app back above the browser tab: the Custom Tab was opened in the app's task, so
 * without this the user was left in it after approving (#376).
 */
class OAuthRedirectActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val uri = intent?.data
        if (OAuthSignIn.isRedirect(uri) && OAuthSignIn.answersSignIn(uri)) {
            val redirect = uri.toString()
            // The sign-in this redirect answers, found by its own `state`, so its result lands on that sign-in only
            // (#1150). One this process didn't start is still handed to the core, which refuses it, but its result
            // goes to no screen: nothing here is waiting for it.
            val (attempt, owner) = OAuthSignIn.attemptFor(uri) ?: (-1L to null)
            OAuthSignIn.report(OAuthResult.Returned, attempt, owner)
            startActivity(returnToApp(this))
            scope.launch {
                val result =
                    try {
                        OAuthResult.SignedIn(complete(redirect))
                    } catch (e: OAuthFailure) {
                        OAuthResult.Failed(e)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        // Anything else the binding throws: text UniFFI can't encode (answersSignIn keeps it away
                        // from the core, #2559) or an internal error. This activity takes redirects from any app, so
                        // the sign-in fails like a refused redirect rather than taking the app down.
                        OAuthResult.Failed(null)
                    }
                OAuthSignIn.report(result, attempt, owner)
            }
        }
        finish()
    }

    internal companion object {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

        /** Exchanges the code; replaced in tests, which have no native core. */
        @Volatile var complete: suspend (String) -> String = { oauthComplete(it) }

        /**
         * The app's existing screen, brought to the front with everything above it (the browser
         * tab) cleared, and not recreated, so the setup screen and its state are still there.
         */
        fun returnToApp(context: Context): Intent =
            Intent(context, MainActivity::class.java).addFlags(
                Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP,
            )
    }
}
