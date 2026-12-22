package app.mailcrane.debug

import android.content.Context
import android.content.res.AssetManager
import app.mailcrane.core.FixtureFile
import app.mailcrane.core.databasePath
import app.mailcrane.core.forgetDownloadedBodies
import app.mailcrane.core.loadTestMail
import app.mailcrane.core.loadTestPgpKeys
import dagger.Binds
import dagger.Module
import dagger.hilt.InstallIn
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withContext
import javax.inject.Inject

/** Where the build copies `tests/fixtures` (`.eml` and `.html` only) in the debug assets. */
private const val FIXTURES_ROOT = "fixtures"

/** Where the build copies the test OpenPGP keys in the debug assets (#1666). */
private const val TEST_KEYS_ROOT = "test-keys"

/**
 * The test keys "Load test OpenPGP keys" reads, and only these: the same list as the core's
 * `TEST_PGP_KEYS` and the build's `copyTestKeyAssets`.
 */
private val TEST_PGP_KEYS = listOf("pgp/alice.sec.asc", "pgp/bob-rsa.pub.asc")

/**
 * Debug builds only (#289): "Load test mail" hands every fixture in the debug assets to the core's
 * `load_test_mail`, which exists only in the debug core. The fixtures are synthetic test data; this
 * passes them on as bytes and never looks inside.
 */
class FixtureDebugTools
    @Inject
    constructor(
        @ApplicationContext private val context: Context,
    ) : DebugTools {
        override val available: Boolean = true

        override suspend fun loadFixtures(): Int =
            withContext(Dispatchers.IO) {
                val files = mutableListOf<FixtureFile>()
                collect(context.assets, FIXTURES_ROOT, files)
                loadTestMail(databasePath(context), files).imported.toInt()
            }

        override val composeLoadHold: StateFlow<Long> get() = hold.asStateFlow()

        override fun setComposeLoadHold(on: Boolean) {
            hold.value = if (on) COMPOSE_LOAD_HOLD_MS else 0
        }

        override suspend fun forgetBodies(): Int =
            withContext(Dispatchers.IO) {
                forgetDownloadedBodies(databasePath(context), null).toInt()
            }

        override suspend fun loadPgpKeys(): Int =
            withContext(Dispatchers.IO) {
                // A missing asset throws here, so the row says it failed.
                val files =
                    TEST_PGP_KEYS.map { path ->
                        FixtureFile(path, context.assets.open("$TEST_KEYS_ROOT/$path").use { it.readBytes() })
                    }
                loadTestPgpKeys(databasePath(context), files).size
            }

        private fun collect(
            assets: AssetManager,
            dir: String,
            out: MutableList<FixtureFile>,
        ) {
            for (name in assets.list(dir).orEmpty().sorted()) {
                val path = "$dir/$name"
                // A directory lists its children; a file lists nothing.
                if (assets.list(path).orEmpty().isNotEmpty()) {
                    collect(assets, path, out)
                } else {
                    val bytes = assets.open(path).use { it.readBytes() }
                    out += FixtureFile(path.removePrefix("$FIXTURES_ROOT/"), bytes)
                }
            }
        }

        companion object {
            /**
             * Process-wide: the binding makes an instance per user, and settings and compose must agree. In memory
             * only, so it's off again after the app restarts (the switch's description says so).
             */
            private val hold = MutableStateFlow(0L)
        }
    }

@Module
@InstallIn(SingletonComponent::class)
abstract class DebugToolsModule {
    @Binds
    abstract fun bindDebugTools(tools: FixtureDebugTools): DebugTools
}
