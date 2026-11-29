package app.mailcrane.core

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** Opens the store once at app start and says why it can't (#682). An interface so it can be faked in tests. */
interface StoreCheckCore {
    /** Opens the store, running any pending upgrade; may wait for another open's upgrade. Never on the main thread. */
    suspend fun checkStore(): StoreCheck
}

/** Calls the core through the generated UniFFI bindings. [dbPath] is the app's database file. */
class UniffiStoreCheckCore(
    private val dbPath: String,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) : StoreCheckCore {
    override suspend fun checkStore(): StoreCheck = withContext(io) { checkStore(dbPath) }
}
