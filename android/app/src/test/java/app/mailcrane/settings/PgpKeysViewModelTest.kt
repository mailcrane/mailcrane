package app.mailcrane.settings

import android.app.Application
import android.net.Uri
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.PgpFailure
import app.mailcrane.core.PgpKeySource
import app.mailcrane.core.PgpSecretKind
import app.mailcrane.core.PgpSecretState
import app.mailcrane.security.AppLock
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancel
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

/**
 * The OpenPGP keys screen's logic (#529 part a): listing, create, import with its passphrase, exports, delete,
 * removing unusable keys, the contacts' keys, the device unlock, and that no secret outlives its use.
 */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class PgpKeysViewModelTest {
    private val core = FakePgpCore()
    private val files = FakePgpFiles()
    private val uri = Uri.parse("content://test/bob.asc")
    private val saveUri = Uri.parse("content://test/saved.asc")
    private val alice = AccountSummary(1, "alice@example.org", "Alice")
    private val carol = AccountSummary(2, "carol@example.org", "Carol")

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private fun viewModel(accounts: List<AccountSummary> = listOf(alice)) =
        PgpKeysViewModel(core, files, AppLock(FakeAppSettings())).also { it.setAccounts(accounts) }

    private fun ByteArray.isZeroed() = all { it == 0.toByte() }

    @Test
    fun listsTheAccountsOwnKeysAndImportedPublicKeys() {
        core.keys +=
            listOf(
                pgpKey("AAAA".repeat(10), accountId = 1),
                pgpKey("BBBB".repeat(10), addresses = listOf("carol@example.org"), accountId = 2),
                pgpKey(
                    "CCCC".repeat(10),
                    secret = PgpSecretState.NONE,
                    source = PgpKeySource.IMPORTED,
                    accountId = 1,
                ),
                // Carol's own key once its secret part was removed: a public key, still Carol's.
                pgpKey("DDDD".repeat(10), secret = PgpSecretState.NONE, source = PgpKeySource.IMPORTED, accountId = 2),
                // A public key whose account is gone: shown on every account.
                pgpKey(
                    "EEEE".repeat(10),
                    secret = PgpSecretState.NONE,
                    source = PgpKeySource.IMPORTED,
                    accountId = null,
                ),
            )
        val vm = viewModel(listOf(alice, carol))
        assertEquals(
            listOf("AAAA".repeat(10)),
            vm.state.value
                .myKeys()
                .map { it.fingerprint },
        )
        assertEquals(
            listOf("CCCC".repeat(10), "EEEE".repeat(10)),
            vm.state.value
                .importedPublicKeys()
                .map { it.fingerprint },
        )
        vm.selectAccount(2)
        assertEquals(
            listOf("BBBB".repeat(10)),
            vm.state.value
                .myKeys()
                .map { it.fingerprint },
        )
        assertEquals(
            listOf("DDDD".repeat(10), "EEEE".repeat(10)),
            vm.state.value
                .importedPublicKeys()
                .map { it.fingerprint },
        )
    }

    @Test
    fun aFailedListSaysSoAndRetries() {
        core.listFails = true
        val vm = viewModel()
        assertTrue(vm.state.value.loadFailed)
        assertNull(vm.state.value.keys)
        core.listFails = false
        vm.retry()
        assertFalse(vm.state.value.loadFailed)
        assertNotNull(vm.state.value.keys)
    }

    @Test
    fun createsAKeyForTheAccountsAddress() {
        val vm = viewModel()
        vm.askCreate()
        assertEquals(PgpDialog.Create(1, "alice@example.org", "Alice"), vm.state.value.dialog)
        vm.confirmCreate()
        assertEquals(listOf(Triple(1L, "alice@example.org", "Alice")), core.generated)
        assertNull(vm.state.value.dialog)
        assertEquals(
            PgpNotice.Kind.Created,
            vm.state.value.notice
                ?.kind,
        )
        assertEquals(
            1,
            vm.state.value
                .myKeys()
                .size,
        )
    }

    @Test
    fun importsAPublicKeyAfterItsPreviewAndZeroesTheFile() {
        val vm = viewModel()
        vm.filePicked(uri)
        val dialog = vm.state.value.dialog as PgpDialog.Import
        assertFalse(dialog.needsPassphrase)
        assertEquals(listOf("CD34".repeat(10)), dialog.keys.map { it.fingerprint })
        assertTrue(vm.holdsSecrets)
        vm.import("")
        assertEquals(listOf<ByteArray?>(null), core.passphrases)
        assertTrue(core.imports.single().isZeroed())
        assertFalse(vm.holdsSecrets)
        assertNull(vm.state.value.dialog)
        assertEquals(
            PgpNotice.Kind.Imported,
            vm.state.value.notice
                ?.kind,
        )
        assertEquals(
            1,
            vm.state.value.notice
                ?.count,
        )
    }

    @Test
    fun aLockedKeyAsksForItsPassphraseAgainWhenWrongAndZeroesEachTry() {
        core.previewed = listOf(pgpPreview(secret = PgpSecretKind.LOCKED))
        core.importFailure = PgpFailure.WrongPassphrase()
        val vm = viewModel()
        vm.filePicked(uri)
        assertTrue((vm.state.value.dialog as PgpDialog.Import).needsPassphrase)
        vm.import("not it at all")
        val again = vm.state.value.dialog as PgpDialog.Import
        assertTrue(again.wrongPassphrase)
        assertEquals(1, again.attempt)
        assertEquals("not it at all", core.passphraseTexts.single())
        assertTrue(checkNotNull(core.passphrases.single()).isZeroed())
        // The file stays for the next try.
        assertTrue(vm.holdsSecrets)
        core.importFailure = null
        vm.import("correct horse battery staple")
        assertEquals("correct horse battery staple", core.passphraseTexts.last())
        assertTrue(checkNotNull(core.passphrases.last()).isZeroed())
        assertTrue(core.imports.all { it.isZeroed() })
        assertFalse(vm.holdsSecrets)
        assertNull(vm.state.value.dialog)
    }

    @Test
    fun cancellingTheImportZeroesTheFile() {
        val vm = viewModel()
        vm.filePicked(uri)
        assertTrue(vm.holdsSecrets)
        vm.cancelDialog()
        assertFalse(vm.holdsSecrets)
        assertNull(vm.state.value.dialog)
        assertTrue(core.previewInputs.single().isZeroed())
    }

    @Test
    fun anUnreadablePreviewSaysWhyAndKeepsNothing() {
        core.previewFailure = PgpFailure.Malformed()
        val vm = viewModel()
        vm.filePicked(uri)
        assertEquals(
            PgpError(R.string.pgp_import_failed_title, R.string.pgp_failure_malformed),
            vm.state.value.error,
        )
        assertTrue(core.previewInputs.single().isZeroed())
        assertFalse(vm.holdsSecrets)
        assertFalse(vm.state.value.busy)
    }

    @Test
    fun aFileTooBigIsNeverPreviewed() {
        files.read = SmimeFileRead.TooBig
        val vm = viewModel()
        vm.filePicked(uri)
        assertEquals(PgpError(R.string.pgp_import_failed_title, R.string.pgp_file_too_big), vm.state.value.error)
        assertTrue(core.previewInputs.isEmpty())
    }

    @Test
    fun aFilePickedBeforeTheAccountsArriveIsReadOnceTheyDo() {
        val vm = PgpKeysViewModel(core, files, AppLock(FakeAppSettings()))
        vm.filePicked(uri)
        assertNull(vm.state.value.dialog)
        vm.setAccounts(listOf(alice))
        assertTrue(vm.state.value.dialog is PgpDialog.Import)
    }

    @Test
    fun savesThePublicKeyAndZeroesWhatWasWritten() {
        val key = pgpKey()
        core.keys += key
        val vm = viewModel()
        vm.savePublic(key)
        val save = vm.state.value.save
        assertEquals("${key.keyId}-public.asc", save?.fileName)
        assertTrue(vm.holdsSecrets)
        vm.saveTo(saveUri)
        assertTrue(
            files.written
                .single()
                .second
                .decodeToString()
                .contains("PUBLIC KEY BLOCK"),
        )
        assertFalse(vm.holdsSecrets)
        assertNull(vm.state.value.save)
        assertEquals(
            PgpNotice.Kind.Saved,
            vm.state.value.notice
                ?.kind,
        )
    }

    @Test
    fun sharesThePublicKeyArmored() {
        val key = pgpKey()
        val vm = viewModel()
        vm.sharePublic(key)
        val share = vm.state.value.share
        checkNotNull(share)
        assertTrue(share.armored.startsWith("-----BEGIN PGP PUBLIC KEY BLOCK-----"))
        vm.shareShown(share)
        assertNull(vm.state.value.share)
    }

    @Test
    fun theSecretExportNeedsTwoMatchingPassphrasesOfEightBytes() {
        val key = pgpKey()
        val vm = viewModel()
        vm.askExportSecret(key)
        vm.exportSecret("long enough one", "long enough two")
        var dialog = vm.state.value.dialog as PgpDialog.ExportSecret
        assertEquals(R.string.pgp_passphrase_mismatch, dialog.problem)
        assertEquals(1, dialog.attempt)
        vm.exportSecret("short", "short")
        dialog = vm.state.value.dialog as PgpDialog.ExportSecret
        assertEquals(R.string.pgp_failure_passphrase_too_short, dialog.problem)
        assertEquals(2, dialog.attempt)
        assertTrue(core.exportPassphrases.isEmpty())
    }

    @Test
    fun exportsTheSecretKeyLockedAndZeroesThePassphraseAndTheFile() {
        val key = pgpKey()
        val vm = viewModel()
        vm.askExportSecret(key)
        vm.exportSecret("correct horse battery staple", "correct horse battery staple")
        assertEquals("correct horse battery staple".length, core.exportPassphrases.single().size)
        assertTrue(core.exportPassphrases.single().isZeroed())
        assertNull(vm.state.value.dialog)
        assertEquals(
            "${key.keyId}-secret.asc",
            vm.state.value.save
                ?.fileName,
        )
        vm.saveTo(saveUri)
        assertEquals(
            "LOCKED ${key.fingerprint}",
            files.written
                .single()
                .second
                .decodeToString(),
        )
        assertTrue(core.exported.single().isZeroed())
        assertFalse(vm.holdsSecrets)
    }

    @Test
    fun aCancelledSaveZeroesTheExport() {
        val key = pgpKey()
        val vm = viewModel()
        vm.askExportSecret(key)
        vm.exportSecret("correct horse battery staple", "correct horse battery staple")
        vm.saveTo(null)
        assertTrue(files.written.isEmpty())
        assertTrue(core.exported.single().isZeroed())
        assertFalse(vm.holdsSecrets)
    }

    /** Review of #529: with no app to save files, the export is dropped and zeroed and the screen says why. */
    @Test
    fun noFileAppZeroesTheExportAndSaysSo() {
        val vm = viewModel()
        vm.askExportSecret(pgpKey())
        vm.exportSecret("correct horse battery staple", "correct horse battery staple")
        vm.noFileApp(saving = true)
        assertNull(vm.state.value.save)
        assertTrue(core.exported.single().isZeroed())
        assertFalse(vm.holdsSecrets)
        assertEquals(PgpError(R.string.pgp_save_failed_title, R.string.pgp_no_file_app), vm.state.value.error)
        vm.noFileApp(saving = false)
        assertEquals(PgpError(R.string.pgp_import_failed_title, R.string.pgp_no_file_app), vm.state.value.error)
    }

    @Test
    fun aFailedWriteSaysSo() {
        files.writeOk = false
        val vm = viewModel()
        vm.savePublic(pgpKey())
        vm.saveTo(saveUri)
        assertEquals(PgpError(R.string.pgp_save_failed_title, R.string.pgp_save_failed), vm.state.value.error)
    }

    @Test
    fun aFailedWriteDiscardsOnlyADocumentThatWasEmpty() {
        // #2969: the picker made the document before the write, so a write that failed or threw discards it, part-written
        // or not. A file the user chose to replace (not empty before the write) stays: its provider may still have it
        // whole (#2969 review).
        for ((empty, throws) in listOf(true to false, true to true, false to false, false to true)) {
            files.writeOk = false
            files.empty = empty
            files.writeThrows = if (throws) java.io.IOException("disk full") else null
            files.discarded.clear()
            val vm = viewModel()
            vm.savePublic(pgpKey())
            vm.saveTo(saveUri)
            assertEquals("empty $empty, throws $throws", if (empty) listOf(saveUri) else emptyList(), files.discarded)
            assertEquals(PgpError(R.string.pgp_save_failed_title, R.string.pgp_save_failed), vm.state.value.error)
        }
    }

    @Test
    fun leavingTheScreenDuringASaveStillWritesTheKeyOrDiscardsTheDocument() {
        // #2969 review: left while the size is asked for, the save goes on, so no empty key file stays behind.
        for (works in listOf(true, false)) {
            val gate = CompletableDeferred<Unit>()
            files.empty = true
            files.beforeEmpty = { gate.await() }
            files.writeOk = works
            files.written.clear()
            files.discarded.clear()
            val vm = viewModel()
            vm.savePublic(pgpKey())
            vm.saveTo(saveUri)
            vm.viewModelScope.cancel()
            gate.complete(Unit)
            assertEquals("works $works", 1, files.written.size)
            assertEquals("works $works", if (works) emptyList() else listOf(saveUri), files.discarded)
        }
    }

    @Test
    fun aDiscardThatFailsChangesNothingElse() {
        files.writeOk = false
        files.discardThrows = SecurityException("refused")
        val vm = viewModel()
        vm.savePublic(pgpKey())
        vm.saveTo(saveUri)
        assertEquals(listOf(saveUri), files.discarded)
        assertEquals(PgpError(R.string.pgp_save_failed_title, R.string.pgp_save_failed), vm.state.value.error)
    }

    @Test
    fun aGoodWriteOrACancelledPickerDiscardsNothing() {
        val vm = viewModel()
        vm.savePublic(pgpKey())
        vm.saveTo(saveUri)
        vm.savePublic(pgpKey())
        vm.saveTo(null)
        assertEquals(1, files.written.size)
        assertTrue(files.discarded.isEmpty())
    }

    @Test
    fun aKeyBehindTheScreenLockAsksForTheUnlockThenRetries() {
        core.authFirst += "export"
        val key = pgpKey()
        val vm = viewModel()
        vm.askExportSecret(key)
        vm.exportSecret("correct horse battery staple", "correct horse battery staple")
        assertNotNull(vm.state.value.auth)
        assertTrue(vm.state.value.busy)
        // The passphrase waits, unzeroed, for the retry.
        assertFalse(core.exportPassphrases.single().isZeroed())
        vm.authDone(true)
        assertNull(vm.state.value.auth)
        assertEquals(2, core.exportPassphrases.size)
        assertTrue(core.exportPassphrases.all { it.isZeroed() })
        assertNotNull(vm.state.value.save)
    }

    @Test
    fun aRetryThatStillNeedsTheUnlockEndsTheCallInsteadOfAskingAgain() {
        // Below API 30 a weak biometric passes the prompt but never opens the screen-lock key (#2473 review).
        core.authFirst += listOf("export", "export")
        val vm = viewModel()
        vm.askExportSecret(pgpKey())
        vm.exportSecret("correct horse battery staple", "correct horse battery staple")
        vm.authDone(true)
        assertNull(vm.state.value.auth)
        assertFalse(vm.state.value.busy)
        assertEquals(
            PgpError(R.string.pgp_export_failed_title, R.string.pgp_failure_authentication_required),
            vm.state.value.error,
        )
        assertEquals(2, core.exportPassphrases.size)
        assertTrue(core.exportPassphrases.all { it.isZeroed() })
        assertFalse(vm.holdsSecrets)
    }

    @Test
    fun aRefusedRetryPointsAtThePinOnlyWhereTheUnlockTakesAWeakBiometric() {
        assertEquals(R.string.pgp_unlock_use_credential, pgpRetryRefusedText(29))
        assertEquals(R.string.pgp_failure_authentication_required, pgpRetryRefusedText(30))
    }

    @Test
    fun aCancelledUnlockZeroesThePassphraseAndKeepsTheDialog() {
        core.authFirst += "export"
        val key = pgpKey()
        val vm = viewModel()
        vm.askExportSecret(key)
        vm.exportSecret("correct horse battery staple", "correct horse battery staple")
        vm.authDone(false)
        assertTrue(core.exportPassphrases.single().isZeroed())
        assertFalse(vm.state.value.busy)
        assertTrue(vm.state.value.dialog is PgpDialog.ExportSecret)
        assertNull(vm.state.value.save)
        assertFalse(vm.holdsSecrets)
    }

    @Test
    fun noScreenLockToUnlockWithSaysWhy() {
        core.authFirst += "export"
        val vm = viewModel()
        vm.askExportSecret(pgpKey())
        vm.exportSecret("correct horse battery staple", "correct horse battery staple")
        vm.authUnavailable()
        assertEquals(PgpError(R.string.pgp_unlock_title, R.string.pgp_unlock_unavailable), vm.state.value.error)
        assertTrue(core.exportPassphrases.single().isZeroed())
        assertFalse(vm.holdsSecrets)
    }

    @Test
    fun aClearedViewModelZeroesEverythingItHolds() {
        core.previewed = listOf(pgpPreview(secret = PgpSecretKind.LOCKED))
        val vm = viewModel()
        vm.filePicked(uri)
        assertTrue(vm.holdsSecrets)
        // onCleared is protected: ViewModel.clear() is what the store calls.
        val clear = androidx.lifecycle.ViewModel::class.java.getDeclaredMethod("onCleared")
        clear.isAccessible = true
        clear.invoke(vm)
        assertFalse(vm.holdsSecrets)
        assertTrue(core.previewInputs.single().isZeroed())
    }

    @Test
    fun aFilePickedWhileADialogIsOpenIsReadOnceItCloses() {
        val key = pgpKey()
        core.keys += key
        val vm = viewModel()
        vm.askDelete(key)
        vm.filePicked(uri)
        assertEquals(PgpDialog.Delete(key), vm.state.value.dialog)
        vm.cancelDialog()
        // The screen hands the accounts over again once nothing is in the way.
        vm.setAccounts(listOf(alice))
        assertTrue(vm.state.value.dialog is PgpDialog.Import)
    }

    @Test
    fun aSaveReturningToANewViewModelSaysTheKeyWasntSaved() {
        // The app was closed while the "save as" was open: the export it held is gone. The document is discarded
        // with nothing written to it (#2969), so only an empty one goes and a file the user chose to replace stays.
        val vm = viewModel()
        files.empty = false
        vm.saveTo(saveUri)
        assertTrue(files.discarded.isEmpty())
        files.empty = true
        vm.saveTo(saveUri)
        assertTrue(files.written.isEmpty())
        assertEquals(listOf(saveUri), files.discarded)
        assertEquals(PgpError(R.string.pgp_save_failed_title, R.string.pgp_save_lost), vm.state.value.error)
        vm.errorShown()
        vm.saveTo(null)
        assertNull(vm.state.value.error)
    }

    @Test
    fun aKeyTooBigToShareAsTextSaysSaveItInstead() {
        core.publicExport = "A".repeat(PGP_SHARE_CAP + 1)
        val vm = viewModel()
        vm.sharePublic(pgpKey())
        assertNull(vm.state.value.share)
        assertEquals(PgpError(R.string.pgp_share_failed_title, R.string.pgp_share_too_big), vm.state.value.error)
    }

    @Test
    fun aShareSheetThatWontOpenSaysSo() {
        val vm = viewModel()
        vm.sharePublic(pgpKey())
        val share = requireNotNull(vm.state.value.share)
        vm.shareFailed(share)
        assertNull(vm.state.value.share)
        assertEquals(PgpError(R.string.pgp_share_failed_title, R.string.pgp_share_failed), vm.state.value.error)
    }

    @Test
    fun deletesAfterConfirmation() {
        val key = pgpKey()
        core.keys += key
        val vm = viewModel()
        vm.askDelete(key)
        assertEquals(PgpDialog.Delete(key), vm.state.value.dialog)
        vm.confirmDelete()
        assertEquals(listOf(key.fingerprint), core.deleted)
        assertTrue(
            vm.state.value
                .myKeys()
                .isEmpty(),
        )
        assertEquals(
            PgpNotice.Kind.Deleted,
            vm.state.value.notice
                ?.kind,
        )
    }

    @Test
    fun removesUnusableSecretKeysOnlyWhenThereAreSome() {
        val vm0 = viewModel()
        vm0.askRemoveUnusable()
        assertNull(vm0.state.value.dialog)
        core.unusable = 2
        val vm = viewModel()
        assertEquals(2, vm.state.value.unusable)
        vm.askRemoveUnusable()
        assertEquals(PgpDialog.RemoveUnusable(2), vm.state.value.dialog)
        vm.confirmRemoveUnusable()
        assertEquals(0, vm.state.value.unusable)
        assertEquals(
            PgpNotice.Kind.RemovedUnusable,
            vm.state.value.notice
                ?.kind,
        )
        assertEquals(
            2,
            vm.state.value.notice
                ?.count,
        )
    }

    @Test
    fun pagesTheContactsKeysFromTheLastEntry() {
        repeat(PGP_PEER_PAGE + 1) { i -> core.peers += pgpPeer(addr = "p%03d@example.org".format(i)) }
        val vm = viewModel()
        assertEquals(
            PGP_PEER_PAGE,
            vm.state.value.peers
                ?.size,
        )
        assertTrue(vm.state.value.peersMore)
        vm.morePeers()
        assertEquals(
            PGP_PEER_PAGE + 1,
            vm.state.value.peers
                ?.size,
        )
        assertFalse(vm.state.value.peersMore)
        assertEquals("p%03d@example.org".format(PGP_PEER_PAGE - 1) to false, core.peerCalls.last())
    }

    @Test
    fun acknowledgesAKeyChangeOrSaysItChangedAgain() {
        core.peers += pgpPeer(keyChangedAt = 1_765_000_000)
        val vm = viewModel()
        val peer = checkNotNull(vm.state.value.peers).single()
        vm.acknowledge(peer)
        assertEquals(listOf("bob@example.org"), core.acknowledged)
        assertEquals(
            PgpNotice.Kind.Acknowledged,
            vm.state.value.notice
                ?.kind,
        )
        assertNull(checkNotNull(vm.state.value.peers).single().keyChangedAt)
        core.peers[0] = pgpPeer(keyChangedAt = 1_766_000_000)
        core.acknowledgeResult = false
        vm.acknowledge(core.peers[0])
        assertEquals(
            PgpNotice.Kind.ChangedAgain,
            vm.state.value.notice
                ?.kind,
        )
    }

    @Test
    fun aFailedContactsListSaysSoAndRetries() {
        core.peersFail = true
        val vm = viewModel()
        assertTrue(vm.state.value.peersFailed)
        core.peersFail = false
        core.peers += pgpPeer()
        vm.retryPeers()
        assertFalse(vm.state.value.peersFailed)
        assertEquals(
            1,
            vm.state.value.peers
                ?.size,
        )
    }

    /** Review of #529: a refresh that failed after Mark as checked is read again from the start, not paged on. */
    @Test
    fun retryAfterAFailedRefreshReadsTheListAgain() {
        core.peers += pgpPeer(keyChangedAt = 1_765_000_000)
        val vm = viewModel()
        val peer = checkNotNull(vm.state.value.peers).single()
        core.peersFail = true
        vm.acknowledge(peer)
        assertTrue(vm.state.value.peersFailed)
        core.peersFail = false
        vm.retryPeers()
        assertEquals(null to false, core.peerCalls.last())
        assertNull(checkNotNull(vm.state.value.peers).single().keyChangedAt)
    }

    @Test
    fun everyFailureHasItsOwnWords() {
        val failures =
            listOf(
                PgpFailure.NotFound(),
                PgpFailure.UnknownAddress(),
                PgpFailure.NoKeys(),
                PgpFailure.TooLarge(),
                PgpFailure.TooManyKeys(),
                PgpFailure.Malformed(),
                PgpFailure.PassphraseRequired(),
                PgpFailure.WrongPassphrase(),
                PgpFailure.PassphraseEmpty(),
                PgpFailure.PassphraseTooShort(),
                PgpFailure.PassphraseTooLong(),
                PgpFailure.NoSecret(),
                PgpFailure.StubbedSecret(),
                PgpFailure.Unsupported(),
                PgpFailure.TooCostly(),
                PgpFailure.TooCostlyTogether(),
                PgpFailure.BadUserId(),
                PgpFailure.NotATestKey(),
                PgpFailure.KeysUnavailable(),
                PgpFailure.AuthenticationRequired(),
                PgpFailure.SecretDamaged(),
                PgpFailure.KeyWrapNotInstalled(),
                PgpFailure.Platform(),
                PgpFailure.Storage(),
                PgpFailure.Internal(),
            )
        assertEquals(failures.size, failures.map(::pgpFailureText).toSet().size)
    }

    @Test
    fun theTestKeysOnlyNoteFollowsTheCore() {
        core.testOnly = true
        assertTrue(viewModel().state.value.testKeysOnly)
    }
}
