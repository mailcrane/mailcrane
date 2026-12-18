package app.mailcrane.settings

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import dagger.Binds
import dagger.Module
import dagger.hilt.InstallIn
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.IOException
import javax.inject.Inject

/**
 * The largest key file the import reads (#529): the core's own limit (`MAX_INPUT_BYTES` in mailcrane-pgp), so a
 * larger file is refused here, before it is read into memory.
 */
internal const val PGP_FILE_CAP = 1024 * 1024

/** The MIME types the file picker offers: key files often come without a type, hence the last. */
internal val PGP_FILE_TYPES = arrayOf("application/pgp-keys", "application/pgp-signature", "text/plain", "*/*")

/** The type a saved key is written as. */
internal const val PGP_KEY_MIME = "application/pgp-keys"

/** Reads a picked key file and writes an exported one, through the picker's grant. An interface for tests. */
interface PgpKeyFiles {
    /** The file's bytes, at most [PGP_FILE_CAP]: the caller zeroes them once it is done. */
    suspend fun read(uri: Uri): SmimeFileRead

    /** Writes [bytes] over the document at [uri]; false if it couldn't be. */
    suspend fun write(
        uri: Uri,
        bytes: ByteArray,
    ): Boolean

    /** Removes the document at [uri], made by the "save as" for a key that can no longer be written. Best effort. */
    suspend fun discard(uri: Uri)
}

/** Through the content resolver, which needs no storage permission for a picked or created document. */
class ContentPgpKeyFiles
    @Inject
    constructor(
        @ApplicationContext private val context: Context,
    ) : PgpKeyFiles {
        private val io: CoroutineDispatcher = Dispatchers.IO

        override suspend fun read(uri: Uri): SmimeFileRead =
            withContext(io) {
                try {
                    context.contentResolver.openInputStream(uri)?.use { readCapped(it, PGP_FILE_CAP) }
                        ?: SmimeFileRead.Unreadable
                } catch (_: IOException) {
                    SmimeFileRead.Unreadable
                } catch (_: SecurityException) {
                    SmimeFileRead.Unreadable
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    // Another app's provider fault: the file comes from outside the app, so it never crashes it.
                    SmimeFileRead.Unreadable
                }
            }

        override suspend fun write(
            uri: Uri,
            bytes: ByteArray,
        ): Boolean =
            withContext(io) {
                try {
                    // "wt": a document picked again is replaced, not written over its start.
                    context.contentResolver.openOutputStream(uri, "wt")?.use { it.write(bytes) } != null
                } catch (_: IOException) {
                    false
                } catch (_: SecurityException) {
                    false
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    false
                }
            }

        override suspend fun discard(uri: Uri) {
            withContext(io) {
                try {
                    DocumentsContract.deleteDocument(context.contentResolver, uri)
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    // The provider may not allow it; an empty file is left, and the screen has said the key wasn't saved.
                }
            }
        }
    }

@Module
@InstallIn(SingletonComponent::class)
abstract class PgpKeyFilesModule {
    @Binds
    abstract fun bindPgpKeyFiles(files: ContentPgpKeyFiles): PgpKeyFiles
}
