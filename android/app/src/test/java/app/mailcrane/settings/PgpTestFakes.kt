package app.mailcrane.settings

import android.net.Uri
import app.mailcrane.core.ImportedKey
import app.mailcrane.core.PgpFailure
import app.mailcrane.core.PgpKeyEntry
import app.mailcrane.core.PgpKeyPreview
import app.mailcrane.core.PgpKeySource
import app.mailcrane.core.PgpKeysCore
import app.mailcrane.core.PgpPeerKey
import app.mailcrane.core.PgpProtection
import app.mailcrane.core.PgpSecretKind
import app.mailcrane.core.PgpSecretState
import kotlinx.coroutines.CompletableDeferred

/** A key as the core lists it; addresses are example ones, as debug builds require. */
internal fun pgpKey(
    fingerprint: String = "AB12".repeat(10),
    addresses: List<String> = listOf("alice@example.org"),
    secret: PgpSecretState = PgpSecretState.PRESENT,
    source: PgpKeySource = PgpKeySource.MINE,
    // A public key, by default, has no account: the account's own keys do.
    accountId: Long? = if (secret == PgpSecretState.NONE) null else 1,
    protection: PgpProtection? = PgpProtection.PLAIN,
    expiresAt: Long? = null,
    revoked: Boolean = false,
) = PgpKeyEntry(
    fingerprint = fingerprint,
    keyId = fingerprint.takeLast(16),
    version = 4u,
    userIds = addresses.map { "Alice <$it>" },
    primaryUserId = addresses.firstOrNull()?.let { "Alice <$it>" },
    addresses = addresses,
    createdAt = 1_700_000_000,
    expiresAt = expiresAt,
    addedAt = 1_750_000_000,
    revoked = revoked,
    canEncrypt = true,
    canSign = secret != PgpSecretState.NONE,
    readable = true,
    source = source,
    secret = secret,
    protection = if (secret == PgpSecretState.NONE) null else protection,
    accountId = accountId,
)

internal fun pgpPreview(
    fingerprint: String = "CD34".repeat(10),
    secret: PgpSecretKind = PgpSecretKind.NONE,
    userId: String = "Bob <bob@example.org>",
) = PgpKeyPreview(
    fingerprint = fingerprint,
    keyId = fingerprint.takeLast(16),
    version = 4u,
    userIds = listOf(userId),
    createdAt = 1_700_000_000,
    expiresAt = null,
    revoked = false,
    canEncrypt = true,
    canSign = secret != PgpSecretKind.NONE,
    secret = secret,
)

internal fun pgpPeer(
    addr: String = "bob@example.org",
    fingerprint: String = "EF56".repeat(10),
    source: PgpKeySource = PgpKeySource.AUTOCRYPT,
    keyChangedAt: Long? = null,
) = PgpPeerKey(
    addr = addr,
    source = source,
    fingerprint = fingerprint,
    keyId = fingerprint.takeLast(16),
    userIds = listOf("<$addr>"),
    createdAt = 1_700_000_000,
    expiresAt = null,
    revoked = false,
    canEncrypt = true,
    readable = true,
    keyTimestamp = 1_760_000_000,
    lastSeen = 1_760_000_000,
    preferEncrypt = true,
    keyChangedAt = keyChangedAt,
    previousFingerprint = keyChangedAt?.let { "0000".repeat(10) },
)

/** The core's OpenPGP calls, in memory. The arrays it is handed are kept, so a test can check they were zeroed. */
internal class FakePgpCore : PgpKeysCore {
    var testOnly = false
    val keys = mutableListOf<PgpKeyEntry>()
    var listFails = false
    var unusable = 0
    var previewed: List<PgpKeyPreview> = listOf(pgpPreview())
    var previewFailure: PgpFailure? = null

    /** Thrown by the next calls that may need the unlock, one each, until empty. */
    val authFirst = mutableListOf<String>()
    var importFailure: PgpFailure? = null
    var importGate: CompletableDeferred<Unit>? = null
    var exportFailure: PgpFailure? = null
    val peers = mutableListOf<PgpPeerKey>()
    var peersFail = false
    val peerCalls = mutableListOf<Pair<String?, Boolean>>()
    var acknowledgeResult = true
    val acknowledged = mutableListOf<String>()
    val imports = mutableListOf<ByteArray>()
    val passphrases = mutableListOf<ByteArray?>()
    val passphraseTexts = mutableListOf<String?>()
    val exportPassphrases = mutableListOf<ByteArray>()
    val exported = mutableListOf<ByteArray>()
    val previewInputs = mutableListOf<ByteArray>()
    val generated = mutableListOf<Triple<Long, String, String>>()
    val deleted = mutableListOf<String>()
    var screenLock = mutableMapOf<Long, Boolean>()
    var screenLockFailure: PgpFailure? = null
    val screenLockCalls = mutableListOf<Boolean>()
    var prefer = mutableMapOf<Long, Boolean>()
    var preferFails = false

    private fun needsAuth(call: String) {
        if (authFirst.firstOrNull() == call) {
            authFirst.removeAt(0)
            throw PgpFailure.AuthenticationRequired()
        }
    }

    override fun testKeysOnly(): Boolean = testOnly

    override suspend fun listKeys(): List<PgpKeyEntry> {
        if (listFails) throw PgpFailure.Storage()
        return keys.toList()
    }

    override suspend fun unusableSecretKeyCount(): Int = unusable

    override suspend fun removeUnusableSecretKeys(): Int {
        val removed = unusable
        unusable = 0
        return removed
    }

    override suspend fun preview(data: ByteArray): List<PgpKeyPreview> {
        previewInputs += data
        previewFailure?.let { throw it }
        return previewed
    }

    override suspend fun import(
        accountId: Long,
        data: ByteArray,
        passphrase: ByteArray?,
    ): List<ImportedKey> {
        imports += data
        passphrases += passphrase
        passphraseTexts += passphrase?.decodeToString()
        importGate?.await()
        needsAuth("import")
        importFailure?.let { throw it }
        return previewed.map { ImportedKey(it.fingerprint, it.secret != PgpSecretKind.NONE) }
    }

    override suspend fun generate(
        accountId: Long,
        address: String,
        displayName: String,
    ): String {
        generated += Triple(accountId, address, displayName)
        val key = pgpKey(fingerprint = "9999".repeat(10), addresses = listOf(address), accountId = accountId)
        keys += key
        return key.fingerprint
    }

    /** What exportPublic returns instead of the small armored stand-in, when set. */
    var publicExport: String? = null

    override suspend fun exportPublic(fingerprint: String): String =
        publicExport ?: "-----BEGIN PGP PUBLIC KEY BLOCK-----\n$fingerprint\n-----END PGP PUBLIC KEY BLOCK-----\n"

    override suspend fun exportSecret(
        fingerprint: String,
        newPassphrase: ByteArray,
    ): ByteArray {
        exportPassphrases += newPassphrase
        needsAuth("export")
        exportFailure?.let { throw it }
        return "LOCKED $fingerprint".encodeToByteArray().also { exported += it }
    }

    override suspend fun delete(fingerprint: String): Boolean {
        deleted += fingerprint
        return keys.removeAll { it.fingerprint == fingerprint }
    }

    override suspend fun listPeerKeys(
        accountId: Long,
        afterAddr: String?,
        afterGossip: Boolean,
        limit: Int,
    ): List<PgpPeerKey> {
        peerCalls += afterAddr to afterGossip
        if (peersFail) throw PgpFailure.Storage()
        val sorted = peers.sortedWith(compareBy({ it.addr }, { it.source == PgpKeySource.GOSSIP }))
        val start =
            if (afterAddr == null) {
                0
            } else {
                sorted.indexOfFirst { it.addr == afterAddr && (it.source == PgpKeySource.GOSSIP) == afterGossip } + 1
            }
        return sorted.drop(start).take(limit)
    }

    override suspend fun acknowledgePeerKeyChange(
        accountId: Long,
        addr: String,
        fingerprint: String,
        keyChangedAt: Long,
    ): Boolean {
        acknowledged += addr
        if (acknowledgeResult) {
            val i = peers.indexOfFirst { it.addr == addr && it.fingerprint == fingerprint }
            if (i >= 0) peers[i] = peers[i].copy(keyChangedAt = null)
        }
        return acknowledgeResult
    }

    override suspend fun getScreenLock(accountId: Long): Boolean = screenLock[accountId] ?: false

    override suspend fun setScreenLock(
        accountId: Long,
        require: Boolean,
    ) {
        screenLockCalls += require
        needsAuth("screenLock")
        screenLockFailure?.let { throw it }
        screenLock[accountId] = require
    }

    override suspend fun getPreferEncrypt(accountId: Long): Boolean {
        if (preferFails) throw IllegalStateException("settings")
        return prefer[accountId] ?: false
    }

    /** Gates for the prefer-encryption writes, in call order: each call waits on its own, when there is one. */
    val preferGates = mutableListOf<CompletableDeferred<Unit>>()
    private var preferCalls = 0

    override suspend fun setPreferEncrypt(
        accountId: Long,
        mutual: Boolean,
    ) {
        preferGates.getOrNull(preferCalls++)?.await()
        if (preferFails) throw IllegalStateException("settings")
        prefer[accountId] = mutual
    }
}

/**
 * Picked and saved files, in memory: what was written is kept, as a copy. A write fails with [writeOk] false or throws
 * [writeThrows], and leaves the document non-empty either way; [empty] is what it was before, and [discarded] records
 * each discard (#2969). [beforeEmpty] runs before [isEmpty] answers.
 */
internal class FakePgpFiles(
    var read: SmimeFileRead = SmimeFileRead.Bytes("-----BEGIN PGP PUBLIC KEY BLOCK-----".encodeToByteArray()),
    var writeOk: Boolean = true,
) : PgpKeyFiles {
    val written = mutableListOf<Pair<Uri, ByteArray>>()
    var empty = true
    var beforeEmpty: suspend () -> Unit = {}
    var writeThrows: Exception? = null
    var discardThrows: Exception? = null
    val discarded = mutableListOf<Uri>()

    override suspend fun read(uri: Uri): SmimeFileRead =
        when (val r = read) {
            is SmimeFileRead.Bytes -> SmimeFileRead.Bytes(r.bytes.copyOf())
            else -> r
        }

    override suspend fun write(
        uri: Uri,
        bytes: ByteArray,
    ): Boolean {
        written += uri to bytes.copyOf()
        empty = false
        writeThrows?.let { throw it }
        return writeOk
    }

    override suspend fun isEmpty(uri: Uri): Boolean {
        beforeEmpty()
        return empty
    }

    override suspend fun discard(uri: Uri) {
        discarded += uri
        discardThrows?.let { throw it }
    }
}
