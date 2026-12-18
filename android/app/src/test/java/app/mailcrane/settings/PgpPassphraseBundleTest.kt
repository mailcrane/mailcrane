package app.mailcrane.settings

import android.app.Application
import android.os.Bundle
import android.util.SparseArray
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.saveable.LocalSaveableStateRegistry
import androidx.compose.runtime.saveable.SaveableStateRegistry
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performTextInput
import androidx.test.platform.app.InstrumentationRegistry
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.PgpSecretKind
import app.mailcrane.security.LocalSecureWindowRequests
import app.mailcrane.security.SecureWindowRequests
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.lang.reflect.Modifier

/**
 * #529: a typed passphrase is never written to the activity's saved state, the Bundle the system keeps (and may write
 * to disk) when the app is in the background. The whole Bundle is searched; a saved canary proves the search reaches
 * what Compose saves.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class PgpPassphraseBundleTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val alice = AccountSummary(1, "alice@example.org", "Alice")
    private val canary = "canary-saved-7f3a"
    private val first = "first-passphrase-91c2"
    private val repeat = "repeat-passphrase-4d8e"

    private fun show(dialog: PgpDialog) {
        compose.activity.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalSecureWindowRequests provides SecureWindowRequests()) {
                    Text(rememberSaveable { canary })
                    PgpKeysContent(
                        PgpKeysState(accountId = 1, keys = emptyList(), peers = emptyList(), dialog = dialog),
                        listOf(alice),
                        onBack = {},
                        actions = PgpActions(),
                    )
                }
            }
        }
        compose.onNodeWithText(canary).assertExists()
    }

    private fun savedState(): Bundle {
        val bundle = Bundle()
        compose.runOnIdle {
            InstrumentationRegistry.getInstrumentation().callActivityOnSaveInstanceState(compose.activity, bundle)
        }
        return bundle
    }

    @Test
    fun theExportPassphrasesAreNeverInTheSavedState() {
        show(PgpDialog.ExportSecret(pgpKey()))
        compose.onNodeWithTag(PGP_PASSPHRASE_TAG).performTextInput(first)
        compose.onNodeWithTag(PGP_REPEAT_TAG).performTextInput(repeat)
        val bundle = savedState()
        assertTrue("the search must reach Compose's saved values: ${bundle.describe()}", bundle.holds(canary))
        assertFalse(bundle.holds(first))
        assertFalse(bundle.holds(repeat))
    }

    @Test
    fun theImportPassphraseIsNeverInTheSavedState() {
        show(PgpDialog.Import(1, listOf(pgpPreview(secret = PgpSecretKind.LOCKED)), needsPassphrase = true))
        compose.onNodeWithTag(PGP_PASSPHRASE_TAG).performTextInput(first)
        val bundle = savedState()
        assertTrue(bundle.describe(), bundle.holds(canary))
        assertFalse(bundle.holds(first))
    }

    /**
     * The same, one level down: everything the screen hands Compose's saveable-state registry, which is what the
     * activity's Bundle is made from. A registry of the test's own, so nothing else decides what reaches it.
     */
    @Test
    fun nothingTypedReachesTheSaveableStateRegistry() {
        val registry = SaveableStateRegistry(restoredValues = null) { true }
        compose.activity.setContent {
            CompositionLocalProvider(LocalSaveableStateRegistry provides registry) {
                MailcraneTheme {
                    CompositionLocalProvider(LocalSecureWindowRequests provides SecureWindowRequests()) {
                        Text(rememberSaveable { canary })
                        PgpKeysContent(
                            PgpKeysState(
                                accountId = 1,
                                keys = emptyList(),
                                peers = emptyList(),
                                dialog = PgpDialog.ExportSecret(pgpKey()),
                            ),
                            listOf(alice),
                            onBack = {},
                            actions = PgpActions(),
                        )
                    }
                }
            }
        }
        compose.onNodeWithTag(PGP_PASSPHRASE_TAG).performTextInput(first)
        compose.onNodeWithTag(PGP_REPEAT_TAG).performTextInput(repeat)
        val saved = compose.runOnIdle { registry.performSave() }
        assertTrue(saved.toString(), saved.holds(canary))
        assertFalse(saved.holds(first))
        assertFalse(saved.holds(repeat))
    }

    /** The Bundle's shape, for a failure message: its keys and each value's type, nested. */
    private fun Any?.describe(): String =
        when (this) {
            is Bundle ->
                keySet().joinToString(prefix = "{", postfix = "}") { key ->
                    @Suppress("DEPRECATION")
                    val value = get(key)
                    "$key=${value.describe()}"
                }
            is Iterable<*> -> joinToString(prefix = "[", postfix = "]") { it.describe() }
            null -> "null"
            else -> this::class.java.simpleName
        }

    /** Whether [text] is anywhere in this value: a Bundle's values, a list's or array's items, or a string. */
    private fun Any?.holds(
        text: String,
        depth: Int = 0,
    ): Boolean =
        when {
            this == null || depth > 12 -> false
            this is Bundle ->
                keySet().any { key ->
                    @Suppress("DEPRECATION")
                    val value = get(key)
                    key.contains(text) || value.holds(text, depth + 1)
                }
            this is Map<*, *> -> entries.any { it.key.holds(text, depth + 1) || it.value.holds(text, depth + 1) }
            this is Iterable<*> -> any { it.holds(text, depth + 1) }
            this is Array<*> -> any { it.holds(text, depth + 1) }
            this is SparseArray<*> -> (0 until size()).any { valueAt(it).holds(text, depth + 1) }
            this is CharSequence -> toString().contains(text)
            this is CharArray -> String(this).contains(text)
            this is ByteArray -> decodeToString().contains(text)
            // Compose wraps its saved map in a Parcelable (ParcelableMapHolder) and a saved state in its own
            // class: their fields are walked too, so nothing Compose keeps is skipped.
            this::class.java.name.startsWith("androidx.") -> fieldsOf(this).any { it.holds(text, depth + 1) }
            else -> toString().contains(text)
        }

    private fun fieldsOf(value: Any): List<Any?> =
        generateSequence<Class<*>>(value::class.java) { it.superclass }
            .takeWhile { it != Any::class.java }
            .flatMap { it.declaredFields.asSequence() }
            .filter { !Modifier.isStatic(it.modifiers) }
            .mapNotNull { field ->
                try {
                    field.isAccessible = true
                    field.get(value)
                } catch (_: Exception) {
                    null
                }
            }.toList()
}
