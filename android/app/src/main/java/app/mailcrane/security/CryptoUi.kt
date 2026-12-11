package app.mailcrane.security

import androidx.annotation.VisibleForTesting
import app.mailcrane.BuildConfig

/**
 * The crypto feature flag (#529): every OpenPGP and S/MIME screen, control and banner is built behind it, off in every
 * build until the end QA pass (the lead's decision on #529). Tests turn it on.
 */
object CryptoUi {
    @Volatile
    @set:VisibleForTesting
    var enabled: Boolean = BuildConfig.CRYPTO_UI
}
