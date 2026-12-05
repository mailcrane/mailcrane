package app.mailcrane.oauth

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * #1453: the generated bindings have no `oauthAttach`, so a finished sign-in reaches an account only
 * through `addAccountGoogle` or `signInAgain`, which check the token logs in to that account first.
 */
class OAuthExportsTest {
    @Test
    fun theUncheckedAttachIsNotExported() {
        // The file facade of the generated `mailcrane_ffi.kt`, loaded without running its initialiser
        // (which would load the native library).
        val bindings = Class.forName("app.mailcrane.core.Mailcrane_ffiKt", false, javaClass.classLoader)
        val names = bindings.declaredMethods.map { it.name }.toSet()
        assertTrue("the facade of the exports", "oauthBegin" in names)
        assertTrue("the checked paths", "addAccountGoogle" in names && "signInAgain" in names)
        assertFalse("no unchecked attach", "oauthAttach" in names)
    }
}
