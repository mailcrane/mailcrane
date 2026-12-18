package app.mailcrane.core

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * The S/MIME certificate calls the settings screen makes (#669, over #666's exports): import a `.p12`, list, remove.
 * Each runs on [Dispatchers.IO], as the keystore may block. An interface so the screen can be tested with a fake.
 * Every call throws [SmimeFailure] with a code only; nothing here logs.
 */
interface SmimeCertificatesCore {
    /** Account [accountId]'s certificates, its own first. @throws SmimeFailure */
    suspend fun list(accountId: Long): List<SmimeCertificate>

    /**
     * Imports [file] (a `.p12` or `.pfx`) for account [accountId], opened with [password] (UTF-8). The caller zeroes
     * both arrays afterwards. @throws SmimeFailure
     */
    suspend fun import(
        accountId: Long,
        file: ByteArray,
        password: ByteArray,
    ): SmimeCertificate

    /**
     * Removes the certificate with [fingerprint] and, for an own one, its key. Returns whether a row was removed.
     * @throws SmimeFailure (a keystore code, [SmimeFailure.KeyStore], [SmimeFailure.KeyInvalidated],
     *   [SmimeFailure.AuthenticationRequired] or [SmimeFailure.KeyUnsupported], when the row is gone but deleting an
     *   own certificate's key failed: the core deletes the row first)
     */
    suspend fun remove(
        accountId: Long,
        fingerprint: String,
    ): Boolean
}

class UniffiSmimeCertificatesCore(
    private val dbPath: String,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) : SmimeCertificatesCore {
    override suspend fun list(accountId: Long): List<SmimeCertificate> =
        withContext(io) { smimeListCertificates(dbPath, accountId) }

    override suspend fun import(
        accountId: Long,
        file: ByteArray,
        password: ByteArray,
    ): SmimeCertificate = withContext(io) { smimeImportPkcs12(dbPath, accountId, file, password) }

    override suspend fun remove(
        accountId: Long,
        fingerprint: String,
    ): Boolean = withContext(io) { smimeRemoveCertificate(dbPath, accountId, fingerprint) }
}
