package app.mailcrane.settings

import android.content.Context
import android.net.Uri
import app.mailcrane.ui.message.discardable
import app.mailcrane.ui.message.documentSize
import app.mailcrane.ui.message.removeDocument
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

/**
 * The MIME types the import picker offers: key files often come without a type, hence the last. Only for opening:
 * a saved key is written as [PGP_SAVE_MIME].
 */
internal val PGP_FILE_TYPES = arrayOf("application/pgp-keys", "application/pgp-signature", "text/plain", "*/*")

/**
 * The type a saved key is written as (#2491). Not `application/pgp-keys`: the documents provider appends the extension
 * it knows for a type when the name doesn't end in it, which made `<KEYID>-public.asc.key`. For octet-stream it
 * appends none, as for a saved attachment (MessageScreen), so the suggested `.asc` name is kept.
 */
internal const val PGP_SAVE_MIME = "application/octet-stream"

/** Reads a picked key file and writes an exported one, through the picker's grant. An interface for tests. */
interface PgpKeyFiles {
    /** The file's bytes, at most [PGP_FILE_CAP]: the caller zeroes them once it is done. */
    suspend fun read(uri: Uri): SmimeFileRead

    /**
     * Writes [bytes] over the document at [uri]; false if it couldn't be. [began] is called just before the bytes are
     * written (#2969), so a failure after it is known to have left the document emptied or part-written.
     */
    suspend fun write(
        uri: Uri,
        bytes: ByteArray,
        began: () -> Unit = {},
    ): Boolean

    /**
     * Deletes the document at [uri] a failed [write] left (#2969), best effort: once the write [began], or while it's
     * empty (the picker's new document). A file the user chose to replace that nothing was written to stays.
     */
    suspend fun discard(
        uri: Uri,
        began: Boolean,
    )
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
            began: () -> Unit,
        ): Boolean =
            withContext(io) {
                try {
                    // "wt": a document picked again is replaced, not written over its start.
                    // Once it's open the old contents are gone ("wt"), so a failure from here on began the write.
                    context.contentResolver.openOutputStream(uri, "wt")?.use {
                        began()
                        it.write(bytes)
                    } != null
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

        override suspend fun discard(
            uri: Uri,
            began: Boolean,
        ) {
            // Each step is best effort and never throws: an unknown size keeps the file, a refused delete leaves it.
            if (discardable(began) { documentSize(context, uri) }) removeDocument(context, uri)
        }
    }

@Module
@InstallIn(SingletonComponent::class)
abstract class PgpKeyFilesModule {
    @Binds
    abstract fun bindPgpKeyFiles(files: ContentPgpKeyFiles): PgpKeyFiles
}
