package app.mailcrane.settings

import android.app.Application
import android.net.Uri
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.SmimeCertificate
import app.mailcrane.core.SmimeCertificateSource
import app.mailcrane.core.SmimeCertificatesCore
import app.mailcrane.core.SmimeFailure
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowLog
import java.io.ByteArrayInputStream

/** A certificate as the core lists it; addresses are example ones, as debug builds require. */
internal fun smimeCert(
    fingerprint: String = "AB".repeat(32),
    source: SmimeCertificateSource = SmimeCertificateSource.OWN,
    addresses: List<String> = listOf("alice@example.org"),
    notBefore: Long = 1_700_000_000,
    notAfter: Long = 1_900_000_000,
    canSign: Boolean = true,
    canEncrypt: Boolean = true,
    hasKey: Boolean = true,
    hardwareBacked: Boolean = false,
) = SmimeCertificate(
    fingerprint = fingerprint,
    source = source,
    subject = "CN=Alice,O=Example",
    addresses = addresses,
    notBefore = notBefore,
    notAfter = notAfter,
    canSign = canSign,
    canEncrypt = canEncrypt,
    hasKey = hasKey,
    hardwareBacked = hardwareBacked,
    addedAt = 1_750_000_000,
)

/** The core's calls, in memory. The arrays it is handed are kept, so a test can check they were zeroed. */
private class FakeSmimeCore : SmimeCertificatesCore {
    val stored = mutableMapOf<Long, MutableList<SmimeCertificate>>()
    var listFails = false
    var listFault: Exception? = null
    var listGate: CompletableDeferred<Unit>? = null
    var importGate: CompletableDeferred<Unit>? = null
    var importFailure: SmimeFailure? = null
    var imported: SmimeCertificate = smimeCert()
    var removeResult: () -> Boolean = { true }
    var removeGate: CompletableDeferred<Unit>? = null
    val removedFrom = mutableListOf<Long>()
    val files = mutableListOf<ByteArray>()
    val passwords = mutableListOf<ByteArray>()
    val passwordTexts = mutableListOf<String>()

    override suspend fun list(accountId: Long): List<SmimeCertificate> {
        if (listFails) throw SmimeFailure.Storage()
        listFault?.let { throw it }
        // Read now, returned after the gate: a slow read that finishes after a newer one.
        val read = stored[accountId].orEmpty().toList()
        listGate?.await()
        return read
    }

    override suspend fun import(
        accountId: Long,
        file: ByteArray,
        password: ByteArray,
    ): SmimeCertificate {
        files += file
        passwords += password
        passwordTexts += password.decodeToString()
        importGate?.await()
        importFailure?.let { throw it }
        val list = stored.getOrPut(accountId) { mutableListOf() }
        list.removeAll { it.fingerprint == imported.fingerprint }
        list += imported
        return imported
    }

    override suspend fun remove(
        accountId: Long,
        fingerprint: String,
    ): Boolean {
        removedFrom += accountId
        removeGate?.await()
        val result = removeResult()
        stored[accountId]?.removeAll { it.fingerprint == fingerprint }
        return result
    }
}

private class FakeFiles(
    var read: SmimeFileRead = SmimeFileRead.Bytes(byteArrayOf(1, 2, 3, 4)),
    var fault: Exception? = null,
) : SmimeFileSource {
    override suspend fun read(uri: Uri): SmimeFileRead =
        fault?.let { throw it } ?: when (val r = read) {
            is SmimeFileRead.Bytes -> SmimeFileRead.Bytes(r.bytes.copyOf())
            else -> r
        }
}

/** The S/MIME certificates screen's logic (#669): import, its failures, remove, and that no secret is kept. */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class SmimeCertificatesViewModelTest {
    private val app: Application = ApplicationProvider.getApplicationContext()
    private val core = FakeSmimeCore()
    private val files = FakeFiles()
    private val uri = Uri.parse("content://test/alice.p12")
    private val secret = "correct horse battery staple"

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private fun viewModel(accounts: List<Long> = listOf(1)) =
        SmimeCertificatesViewModel(core, files).also { it.setAccounts(accounts) }

    @Test
    fun listsTheFirstAccountsOwnCertificatesOnly() {
        core.stored[1] =
            mutableListOf(
                smimeCert("AA".repeat(32)),
                smimeCert("BB".repeat(32), source = SmimeCertificateSource.PEER),
            )
        core.stored[2] = mutableListOf(smimeCert("CC".repeat(32)))
        val vm = viewModel(listOf(1, 2))
        assertEquals(1L, vm.state.value.accountId)
        assertEquals(
            listOf("AA".repeat(32)),
            vm.state.value.certificates
                ?.map { it.fingerprint },
        )
        vm.selectAccount(2)
        assertEquals(
            listOf("CC".repeat(32)),
            vm.state.value.certificates
                ?.map { it.fingerprint },
        )
        // The chosen account stays while it exists; when it goes, the first takes its place.
        vm.setAccounts(listOf(1, 2))
        assertEquals(2L, vm.state.value.accountId)
        vm.setAccounts(listOf(1))
        assertEquals(1L, vm.state.value.accountId)
    }

    @Test
    fun noAccountListsNothing() {
        val vm = viewModel(emptyList())
        assertNull(vm.state.value.accountId)
        vm.filePicked(uri)
        assertNull(vm.state.value.prompt)
    }

    @Test
    fun aListThatCantBeReadSaysSoAndRetries() {
        core.listFails = true
        val vm = viewModel()
        assertTrue(vm.state.value.loadFailed)
        assertNull(vm.state.value.certificates)
        core.listFails = false
        vm.retry()
        assertFalse(vm.state.value.loadFailed)
        assertEquals(emptyList<SmimeCertificate>(), vm.state.value.certificates)
    }

    @Test
    fun aPickedFileAsksForItsPasswordAndImports() {
        val vm = viewModel()
        vm.filePicked(uri)
        assertEquals(SmimePasswordPrompt(), vm.state.value.prompt)
        assertTrue(vm.holdsFile)
        vm.import(secret)
        assertNull(vm.state.value.prompt)
        assertEquals(
            SmimeNotice.Kind.Imported,
            vm.state.value.notice
                ?.kind,
        )
        assertEquals(listOf(core.imported), vm.state.value.certificates)
        assertEquals(listOf(secret), core.passwordTexts)
    }

    @Test
    fun noPasswordSendsAnEmptyOne() {
        val vm = viewModel()
        vm.filePicked(uri)
        vm.import("")
        assertEquals(listOf(""), core.passwordTexts)
        assertEquals(
            SmimeNotice.Kind.Imported,
            vm.state.value.notice
                ?.kind,
        )
    }

    /** #669: the same file twice keeps one row and says it was updated. */
    @Test
    fun theSameFileAgainIsAnUpdate() {
        val vm = viewModel()
        vm.filePicked(uri)
        vm.import(secret)
        vm.noticeShown(requireNotNull(vm.state.value.notice))
        vm.filePicked(uri)
        vm.import(secret)
        assertEquals(
            SmimeNotice.Kind.Updated,
            vm.state.value.notice
                ?.kind,
        )
        assertEquals(
            1,
            vm.state.value.certificates
                ?.size,
        )
    }

    @Test
    fun aWrongPasswordKeepsTheDialogAndTheFileAndEmptiesTheField() {
        val vm = viewModel()
        vm.filePicked(uri)
        core.importFailure = SmimeFailure.WrongPassword()
        vm.import("wrong")
        assertEquals(SmimePasswordPrompt(attempt = 1, wrongPassword = true), vm.state.value.prompt)
        assertTrue(vm.holdsFile)
        assertNull(vm.state.value.error)
        core.importFailure = null
        vm.import(secret)
        assertNull(vm.state.value.prompt)
        assertFalse(vm.holdsFile)
        // The same file both times.
        assertTrue(core.files[0] === core.files[1])
    }

    @Test
    fun anyOtherFailureClosesTheDialogWithItsSentence() {
        val vm = viewModel()
        vm.filePicked(uri)
        core.importFailure = SmimeFailure.LegacyCipher()
        vm.import(secret)
        assertNull(vm.state.value.prompt)
        assertFalse(vm.holdsFile)
        assertEquals(
            SmimeError(R.string.smime_import_failed_title, R.string.smime_failure_legacy_cipher),
            vm.state.value.error,
        )
        vm.errorShown()
        assertNull(vm.state.value.error)
    }

    @Test
    fun aFaultInTheBindingsSaysSomethingWentWrong() {
        // Not an SmimeFailure: what a panic in the core comes as.
        val failing =
            object : SmimeCertificatesCore by core {
                override suspend fun import(
                    accountId: Long,
                    file: ByteArray,
                    password: ByteArray,
                ): SmimeCertificate = throw IllegalStateException(secret)
            }
        val other = SmimeCertificatesViewModel(failing, files).also { it.setAccounts(listOf(1)) }
        other.filePicked(uri)
        other.import(secret)
        assertEquals(SmimeError(R.string.smime_import_failed_title, R.string.smime_unexpected), other.state.value.error)
        assertFalse(other.holdsFile)
    }

    @Test
    fun aFileTooBigOrUnreadableNeverAsksForAPassword() {
        files.read = SmimeFileRead.TooBig
        val vm = viewModel()
        vm.filePicked(uri)
        assertNull(vm.state.value.prompt)
        assertEquals(SmimeError(R.string.smime_import_failed_title, R.string.smime_file_too_big), vm.state.value.error)
        assertEquals(
            "That file is too big to be a certificate",
            app.getString(R.string.smime_file_too_big).substringBefore("."),
        )
        vm.errorShown()
        files.read = SmimeFileRead.Unreadable
        vm.filePicked(uri)
        assertEquals(
            R.string.smime_file_unreadable,
            vm.state.value.error
                ?.text,
        )
        assertFalse(vm.holdsFile)
    }

    @Test
    fun theButtonsAreOffWhileImportingAndASecondTapDoesNothing() {
        val gate = CompletableDeferred<Unit>()
        core.importGate = gate
        val vm = viewModel()
        vm.filePicked(uri)
        vm.import(secret)
        assertEquals(
            true,
            vm.state.value.prompt
                ?.importing,
        )
        vm.import(secret)
        vm.cancelImport()
        assertNotNull("cancel waits for the import", vm.state.value.prompt)
        gate.complete(Unit)
        assertEquals(1, core.passwords.size)
        assertNull(vm.state.value.prompt)
    }

    /** #669: no copy of the password or the key file outlives the call. */
    @Test
    fun thePasswordAndTheFileAreZeroedAfterTheCall() {
        val vm = viewModel()
        vm.filePicked(uri)
        vm.import(secret)
        assertTrue(core.passwords.single().all { it == 0.toByte() })
        assertTrue(core.files.single().all { it == 0.toByte() })
        assertFalse(vm.holdsFile)
        // And after a failure.
        vm.filePicked(uri)
        core.importFailure = SmimeFailure.WrongPassword()
        vm.import(secret)
        assertTrue(core.passwords.last().all { it == 0.toByte() })
        // A cancel drops the file it kept for another try.
        vm.cancelImport()
        assertFalse(vm.holdsFile)
        assertTrue(core.files.last().all { it == 0.toByte() })
    }

    @Test
    fun thePasswordReachesNoLogAndNoState() {
        ShadowLog.clear()
        val vm = viewModel()
        vm.filePicked(uri)
        core.importFailure = SmimeFailure.WrongPassword()
        vm.import(secret)
        assertFalse(
            vm.state.value
                .toString()
                .contains(secret),
        )
        core.importFailure = SmimeFailure.Malformed()
        vm.import(secret)
        core.importFailure = null
        vm.filePicked(uri)
        vm.import(secret)
        assertFalse(
            vm.state.value
                .toString()
                .contains(secret),
        )
        val logged = ShadowLog.getLogs().joinToString("\n") { "${it.tag} ${it.msg} ${it.throwable}" }
        assertFalse(logged.contains(secret))
        // Nor does an error's message carry it: the core's failures have none.
        assertEquals("", SmimeFailure.WrongPassword().message)
    }

    @Test
    fun removingSaysWhatHappened() {
        core.stored[1] = mutableListOf(smimeCert("AA".repeat(32)), smimeCert("BB".repeat(32)))
        val vm = viewModel()
        val first = requireNotNull(vm.state.value.certificates).first()
        vm.askRemove(first)
        assertEquals(first, vm.state.value.confirmRemove)
        vm.confirmRemove()
        assertNull(vm.state.value.confirmRemove)
        assertEquals(
            SmimeNotice.Kind.Removed,
            vm.state.value.notice
                ?.kind,
        )
        assertEquals(
            listOf("BB".repeat(32)),
            vm.state.value.certificates
                ?.map { it.fingerprint },
        )
    }

    @Test
    fun aRowAlreadyGoneRefreshesTheListQuietly() {
        core.stored[1] = mutableListOf(smimeCert())
        val vm = viewModel()
        core.removeResult = { false }
        vm.askRemove(smimeCert())
        vm.confirmRemove()
        assertNull(vm.state.value.notice)
        assertNull(vm.state.value.error)
        assertEquals(emptyList<SmimeCertificate>(), vm.state.value.certificates)
    }

    @Test
    fun aKeyLeftInSecureStorageIsRemovedAtTheNextStart() {
        core.stored[1] = mutableListOf(smimeCert())
        val vm = viewModel()
        core.removeResult = { throw SmimeFailure.KeyStore() }
        vm.askRemove(smimeCert())
        vm.confirmRemove()
        assertEquals(
            SmimeNotice.Kind.RemovedKeyLeft,
            vm.state.value.notice
                ?.kind,
        )
        assertEquals(
            "Removed. Secure storage will clean up the key next time the app starts",
            app.getString(R.string.smime_removed_key_left),
        )
    }

    /** Review of #2446: the core deletes the row before the key, so any keystore code means "removed, key left". */
    @Test
    fun everyKeystoreCodeFromRemoveSaysTheRowWent() {
        val codes =
            listOf(
                SmimeFailure.KeyStore(),
                SmimeFailure.KeyInvalidated(),
                SmimeFailure.AuthenticationRequired(),
                SmimeFailure.KeyUnsupported(),
            )
        for (code in codes) {
            core.stored[1] = mutableListOf(smimeCert())
            val vm = viewModel()
            core.removeResult = { throw code }
            vm.askRemove(smimeCert())
            vm.confirmRemove()
            assertEquals(
                code::class.simpleName,
                SmimeNotice.Kind.RemovedKeyLeft,
                vm.state.value.notice
                    ?.kind,
            )
            assertNull(code::class.simpleName, vm.state.value.error)
        }
    }

    /** Review of #2446 (blocking): Remove never acts on an account the user didn't confirm it for. */
    @Test
    fun aRemoveForAnAccountThatWentRemovesNothingElsewhere() {
        val shared = smimeCert()
        core.stored[1] = mutableListOf(shared)
        core.stored[2] = mutableListOf(shared)
        val vm = viewModel(listOf(1, 2))
        vm.askRemove(shared)
        // Account 1 is removed while "Remove the certificate?" is showing.
        vm.setAccounts(listOf(2))
        assertNull(vm.state.value.confirmRemove)
        assertEquals(2L, vm.state.value.accountId)
        vm.confirmRemove()
        assertEquals(emptyList<Long>(), core.removedFrom)
        assertEquals(listOf(shared), core.stored[2])
    }

    @Test
    fun aRemoveUnderWayStaysWithItsAccount() {
        val shared = smimeCert()
        core.stored[1] = mutableListOf(shared)
        core.stored[2] = mutableListOf(shared)
        val gate = CompletableDeferred<Unit>()
        core.removeGate = gate
        val vm = viewModel(listOf(1, 2))
        vm.askRemove(shared)
        vm.confirmRemove()
        // The account list changes mid-call: the switch waits, and the call stays on account 1.
        vm.setAccounts(listOf(2))
        vm.selectAccount(2)
        assertEquals(1L, vm.state.value.accountId)
        gate.complete(Unit)
        assertEquals(listOf(1L), core.removedFrom)
        assertEquals(listOf(shared), core.stored[2])
        assertEquals(2L, vm.state.value.accountId)
        assertEquals(listOf(shared), vm.state.value.certificates)
    }

    /** Review of #2446: a file picked while the page was being recreated waits for its account. */
    @Test
    fun aFilePickedBeforeTheAccountsAreKnownIsReadOnceTheyAre() {
        val vm = SmimeCertificatesViewModel(core, files)
        vm.filePicked(uri)
        assertNull(vm.state.value.prompt)
        vm.setAccounts(listOf(1))
        assertEquals(SmimePasswordPrompt(), vm.state.value.prompt)
        assertTrue(vm.holdsFile)
    }

    @Test
    fun anotherRemoveFailureShowsItsSentence() {
        core.stored[1] = mutableListOf(smimeCert())
        val vm = viewModel()
        core.removeResult = { throw SmimeFailure.Storage() }
        vm.askRemove(smimeCert())
        vm.confirmRemove()
        assertEquals(
            SmimeError(R.string.smime_remove_failed_title, R.string.smime_failure_storage),
            vm.state.value.error,
        )
    }

    @Test
    fun aFaultInTheBindingsWhileListingOrRemovingNeverCrashes() {
        core.listFault = IllegalStateException("panic")
        val vm = viewModel()
        assertTrue(vm.state.value.loadFailed)
        core.listFault = null
        vm.retry()
        assertFalse(vm.state.value.loadFailed)
        core.removeResult = { throw IllegalStateException("panic") }
        vm.askRemove(smimeCert())
        vm.confirmRemove()
        assertEquals(
            SmimeError(R.string.smime_remove_failed_title, R.string.smime_unexpected),
            vm.state.value.error,
        )
        assertFalse(vm.state.value.removing)
        assertNull(vm.state.value.confirmRemove)
    }

    @Test
    fun aProviderFaultIsAnUnreadableFile() {
        files.fault = IllegalArgumentException("bad uri")
        val vm = viewModel()
        vm.filePicked(uri)
        assertNull(vm.state.value.prompt)
        assertFalse(vm.holdsFile)
        assertEquals(
            SmimeError(R.string.smime_import_failed_title, R.string.smime_file_unreadable),
            vm.state.value.error,
        )
    }

    @Test
    fun anAccountChangeWhileTheDialogIsOpenIsTakenWhenItCloses() {
        core.stored[2] = mutableListOf(smimeCert(fingerprint = "CD".repeat(32)))
        val vm = viewModel(listOf(1, 2))
        vm.filePicked(uri)
        // Account 1 goes while its dialog is open: the dialog keeps it until it closes.
        vm.setAccounts(listOf(2))
        assertEquals(1L, vm.state.value.accountId)
        vm.cancelImport()
        assertEquals(2L, vm.state.value.accountId)
        assertEquals(core.stored[2], vm.state.value.certificates)
    }

    /** #669: every code has a sentence of its own with a next step; the spec's words where it gives them. */
    @Test
    fun everyFailureCodeHasItsOwnSentence() {
        val table: List<Pair<SmimeFailure, String?>> =
            listOf(
                SmimeFailure.WrongPassword() to null,
                SmimeFailure.Malformed() to null,
                SmimeFailure.LegacyCipher() to "old, insecure encryption: ask whoever issued it for a new file",
                SmimeFailure.OverLimit() to null,
                SmimeFailure.NoKey() to null,
                SmimeFailure.NoMatchingCertificate() to null,
                SmimeFailure.UnsupportedKey() to "RSA, or P-256/P-384 only",
                SmimeFailure.BadCertificate() to null,
                SmimeFailure.Unusable() to "can neither sign nor encrypt mail",
                SmimeFailure.WeakKey() to "RSA under 2048 bits",
                SmimeFailure.NotATestKey() to "Debug builds accept only example addresses",
                SmimeFailure.NoAccount() to null,
                SmimeFailure.KeyInvalidated() to "secure storage lost this key: import the file again",
                SmimeFailure.AuthenticationRequired() to "set a screen lock, then try again",
                SmimeFailure.KeyUnsupported() to null,
                SmimeFailure.KeyStore() to null,
                SmimeFailure.Storage() to null,
            )
        assertEquals("all 17 codes", 17, table.size)
        val texts = table.map { (failure, _) -> app.getString(smimeFailureText(failure)) }
        assertEquals("each its own", texts.size, texts.toSet().size)
        for ((i, row) in table.withIndex()) {
            val (failure, words) = row
            val text = texts[i]
            // A sentence, then the next step.
            assertTrue("${failure::class.simpleName}: $text", text.endsWith("."))
            if (words != null) assertTrue("${failure::class.simpleName}: $text", text.contains(words))
        }
    }

    @Test
    fun aFileIsReadToItsCapAndNoFurther() {
        val cap = 16
        val exact = readCapped(ByteArrayInputStream(ByteArray(cap) { 7 }), cap)
        assertEquals(cap, (exact as SmimeFileRead.Bytes).bytes.size)
        assertEquals(SmimeFileRead.TooBig, readCapped(ByteArrayInputStream(ByteArray(cap + 1)), cap))
        val small = readCapped(ByteArrayInputStream(byteArrayOf(1, 2, 3)), cap)
        assertEquals(listOf<Byte>(1, 2, 3), (small as SmimeFileRead.Bytes).bytes.toList())
        assertEquals(1024 * 1024, SMIME_FILE_CAP)
    }

    /** Self-review of #2446: a stream whose read(buffer) returns 0 forever still ends at the cap. */
    @Test
    fun aStreamThatReadsZeroBytesStillMovesOn() {
        val zeroes =
            object : java.io.InputStream() {
                override fun read(): Int = 9

                override fun read(
                    b: ByteArray,
                    off: Int,
                    len: Int,
                ): Int = 0
            }
        assertEquals(SmimeFileRead.TooBig, readCapped(zeroes, 16))
    }

    /** Self-review of #2446: an older list read that finishes last doesn't bring a removed row back. */
    @Test
    fun onlyTheNewestListReadIsShown() {
        core.stored[1] = mutableListOf(smimeCert())
        val vm = viewModel()
        val slow = CompletableDeferred<Unit>()
        core.listGate = slow
        vm.retry()
        core.listGate = null
        core.stored[1] = mutableListOf()
        vm.retry()
        assertEquals(emptyList<SmimeCertificate>(), vm.state.value.certificates)
        slow.complete(Unit)
        assertEquals(emptyList<SmimeCertificate>(), vm.state.value.certificates)
    }
}
