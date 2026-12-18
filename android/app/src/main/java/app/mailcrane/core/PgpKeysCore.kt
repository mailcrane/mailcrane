package app.mailcrane.core

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * The OpenPGP key calls the keys screen and each account's Encryption rows make (#529 part a, over #2030's exports):
 * list, preview, import, generate, export, delete, the contacts' keys, and the account's Prefer encryption and screen
 * lock. Each runs on [Dispatchers.IO], as the key wrap may block. An interface so the screens can be tested with a
 * fake. Every key call throws [PgpFailure] with a code only (Prefer encryption, [SettingsFailure]); nothing here logs.
 */
interface PgpKeysCore {
    /** Whether this build takes only keys on example domains (a debug build), which the screen says. */
    fun testKeysOnly(): Boolean

    /** Every stored key, the user's own and those they imported. @throws PgpFailure */
    suspend fun listKeys(): List<PgpKeyEntry>

    /** How many secret keys can't be unlocked on this device any more. @throws PgpFailure */
    suspend fun unusableSecretKeyCount(): Int

    /** Clears those secret keys, keeping their public parts; how many were cleared. @throws PgpFailure */
    suspend fun removeUnusableSecretKeys(): Int

    /** The keys in [data] (armored or binary), not stored. @throws PgpFailure */
    suspend fun preview(data: ByteArray): List<PgpKeyPreview>

    /**
     * Imports every key in [data] for account [accountId], a locked secret key opened with [passphrase] (UTF-8). The
     * caller zeroes both arrays afterwards. @throws PgpFailure
     */
    suspend fun import(
        accountId: Long,
        data: ByteArray,
        passphrase: ByteArray?,
    ): List<ImportedKey>

    /** Makes a key for [address], the account's own; the core builds the user id. Its fingerprint. @throws PgpFailure */
    suspend fun generate(
        accountId: Long,
        address: String,
        displayName: String,
    ): String

    /** The key's public part, armored. @throws PgpFailure */
    suspend fun exportPublic(fingerprint: String): String

    /**
     * The secret key locked with [newPassphrase] and armored. The caller zeroes the passphrase and the result.
     * @throws PgpFailure
     */
    suspend fun exportSecret(
        fingerprint: String,
        newPassphrase: ByteArray,
    ): ByteArray

    /** Deletes the key, public and secret; false if there was none. @throws PgpFailure */
    suspend fun delete(fingerprint: String): Boolean

    /** One page of the account's contacts' keys, after the entry named by [afterAddr] and [afterGossip]. */
    suspend fun listPeerKeys(
        accountId: Long,
        afterAddr: String?,
        afterGossip: Boolean,
        limit: Int,
    ): List<PgpPeerKey>

    /** Clears the key-change mark the user was shown; false if the key changed again since. @throws PgpFailure */
    suspend fun acknowledgePeerKeyChange(
        accountId: Long,
        addr: String,
        fingerprint: String,
        keyChangedAt: Long,
    ): Boolean

    /** Whether the account's secret keys need the screen lock. @throws PgpFailure */
    suspend fun getScreenLock(accountId: Long): Boolean

    /** Sets it and re-wraps the account's keys; all or nothing. @throws PgpFailure */
    suspend fun setScreenLock(
        accountId: Long,
        require: Boolean,
    )

    /** The account's Autocrypt `prefer-encrypt=mutual`. @throws SettingsFailure */
    suspend fun getPreferEncrypt(accountId: Long): Boolean

    /** @throws SettingsFailure */
    suspend fun setPreferEncrypt(
        accountId: Long,
        mutual: Boolean,
    )
}

class UniffiPgpKeysCore(
    private val dbPath: String,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) : PgpKeysCore {
    override fun testKeysOnly(): Boolean = pgpTestKeysOnly()

    override suspend fun listKeys(): List<PgpKeyEntry> = withContext(io) { pgpListKeys(dbPath) }

    override suspend fun unusableSecretKeyCount(): Int =
        withContext(io) { pgpUnusableSecretKeyCount(dbPath).toInt().coerceAtLeast(0) }

    override suspend fun removeUnusableSecretKeys(): Int =
        withContext(io) { pgpRemoveUnusableSecretKeys(dbPath).toInt().coerceAtLeast(0) }

    override suspend fun preview(data: ByteArray): List<PgpKeyPreview> = withContext(io) { pgpPreviewKeys(data) }

    override suspend fun import(
        accountId: Long,
        data: ByteArray,
        passphrase: ByteArray?,
    ): List<ImportedKey> = withContext(io) { pgpImportKeys(dbPath, accountId, data, passphrase) }

    override suspend fun generate(
        accountId: Long,
        address: String,
        displayName: String,
    ): String = withContext(io) { pgpGenerateKey(dbPath, accountId, address, displayName) }

    override suspend fun exportPublic(fingerprint: String): String =
        withContext(io) { pgpExportPublicKey(dbPath, fingerprint) }

    override suspend fun exportSecret(
        fingerprint: String,
        newPassphrase: ByteArray,
    ): ByteArray = withContext(io) { pgpExportSecretKey(dbPath, fingerprint, newPassphrase) }

    override suspend fun delete(fingerprint: String): Boolean = withContext(io) { pgpDeleteKey(dbPath, fingerprint) }

    override suspend fun listPeerKeys(
        accountId: Long,
        afterAddr: String?,
        afterGossip: Boolean,
        limit: Int,
    ): List<PgpPeerKey> =
        withContext(io) {
            pgpListPeerKeys(dbPath, accountId, afterAddr, afterGossip, limit.coerceIn(1, 200).toUInt())
        }

    override suspend fun acknowledgePeerKeyChange(
        accountId: Long,
        addr: String,
        fingerprint: String,
        keyChangedAt: Long,
    ): Boolean = withContext(io) { pgpAcknowledgePeerKeyChange(dbPath, accountId, addr, fingerprint, keyChangedAt) }

    override suspend fun getScreenLock(accountId: Long): Boolean =
        withContext(io) { pgpGetScreenLock(dbPath, accountId) }

    override suspend fun setScreenLock(
        accountId: Long,
        require: Boolean,
    ) = withContext(io) { pgpSetScreenLock(dbPath, accountId, require) }

    override suspend fun getPreferEncrypt(accountId: Long): Boolean =
        withContext(io) { getAutocryptPreferEncrypt(dbPath, accountId) }

    override suspend fun setPreferEncrypt(
        accountId: Long,
        mutual: Boolean,
    ) = withContext(io) { setAutocryptPreferEncrypt(dbPath, accountId, mutual) }
}
