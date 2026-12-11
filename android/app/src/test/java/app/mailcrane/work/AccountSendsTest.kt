package app.mailcrane.work

import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Test

/** One sender per account, and interrupted sends checked before an account's first send (#838 review). */
class AccountSendsTest {
    private val log = mutableListOf<String>()

    private suspend fun recover(account: Long) {
        log += "recover $account"
    }

    private suspend fun send(account: Long): Int {
        log += "send $account"
        return 0
    }

    @Test
    fun withoutAStartUpReadEachAccountIsCheckedOnceBeforeItsFirstSend() =
        runTest {
            // #838: start-up couldn't read the accounts.
            val sends = AccountSends()
            sends.send(1, ::recover, ::send)
            sends.send(1, ::recover, ::send)
            sends.send(2, ::recover, ::send)
            assertEquals(listOf("recover 1", "send 1", "send 1", "recover 2", "send 2"), log)
        }

    @Test
    fun aFailedCheckIsTriedAgainBeforeTheNextSend() =
        runTest {
            val sends = AccountSends()
            var offline = true
            val flaky: suspend (Long) -> Unit = {
                log += "recover $it"
                if (offline) throw SyncFailure.Failed(SyncErrorKind.NETWORK)
            }
            sends.send(1, flaky, ::send)
            offline = false
            sends.send(1, flaky, ::send)
            sends.send(1, flaky, ::send)
            assertEquals(listOf("recover 1", "send 1", "recover 1", "send 1", "send 1"), log)
        }

    @Test
    fun afterAStartUpReadOnlyAccountsWhoseCheckFailedAreCheckedAgain() =
        runTest {
            val sends = AccountSends()
            val failsFor2: suspend (Long) -> Unit = {
                log += "recover $it"
                if (it == 2L) throw SyncFailure.Failed(SyncErrorKind.NETWORK)
            }
            sends.startUp(listOf(1, 2), failsFor2)
            log.clear()
            // 1 was checked; 3 had nothing queued or sending at start-up; 2's check failed.
            sends.send(1, ::recover, ::send)
            sends.send(3, ::recover, ::send)
            sends.send(2, ::recover, ::send)
            assertEquals(listOf("send 1", "send 3", "recover 2", "send 2"), log)
        }

    @Test
    fun aCheckNeverRunsWhileAnotherSenderOfTheAccountIsMidSend() =
        runTest {
            // The worker is mid-send (its own check failed, so the account still needs one) when a send
            // loop starts: the loop's check waits for the worker's send, or that message would be re-queued.
            val sends = AccountSends()
            val offline: suspend (Long) -> Unit = {
                log += "recover $it fails"
                throw SyncFailure.Failed(SyncErrorKind.NETWORK)
            }
            val release = CompletableDeferred<Unit>()
            val worker =
                async {
                    sends.send(1, offline) {
                        log += "worker sends $it"
                        release.await()
                        log += "worker done"
                    }
                }
            yield()
            val loop = async { sends.send(1, ::recover, ::send) }
            yield()
            release.complete(Unit)
            worker.await()
            loop.await()
            assertEquals(
                listOf("recover 1 fails", "worker sends 1", "worker done", "recover 1", "send 1"),
                log,
            )
        }

    @Test
    fun everySendAttemptMarksTheAccountsOutboxChangedEvenWhenItThrows() =
        runTest {
            // #1358: an open Outbox re-reads after each try, sent, failed or thrown; #1314: and when it starts, to
            // show which rows are going out.
            val changed = mutableListOf<Long>()
            val sends = AccountSends(changed = { changed += it })
            sends.send(3, ::recover, ::send)
            assertEquals(listOf(3L, 3L), changed)
            try {
                sends.send(3, ::recover) { throw SyncFailure.Failed(SyncErrorKind.NETWORK) }
            } catch (_: SyncFailure) {
                // expected
            }
            assertEquals(listOf(3L, 3L, 3L, 3L), changed)
        }

    @Test
    fun anAccountIsActiveOnlyWhileItsSendRuns() =
        runTest {
            // #1314: what the "Sending…" strip and the Outbox rows show.
            val changed = mutableListOf<Long>()
            val sends = AccountSends(changed = { changed += it })
            assertEquals(emptySet<Long>(), sends.active.value)
            val release = CompletableDeferred<Unit>()
            val seen = mutableListOf<Set<Long>>()
            val running =
                async {
                    sends.send(7, ::recover) {
                        seen += sends.active.value
                        release.await()
                    }
                }
            yield()
            assertEquals(setOf(7L), sends.active.value)
            assertEquals(listOf(7L), changed)
            release.complete(Unit)
            running.await()
            assertEquals(listOf(setOf(7L)), seen)
            assertEquals(emptySet<Long>(), sends.active.value)
            assertEquals(listOf(7L, 7L), changed)
            try {
                sends.send(7, ::recover) {
                    seen += sends.active.value
                    throw SyncFailure.Failed(SyncErrorKind.NETWORK)
                }
            } catch (_: SyncFailure) {
                // expected
            }
            assertEquals(listOf(setOf(7L), setOf(7L)), seen)
            assertEquals(emptySet<Long>(), sends.active.value)
        }

    @Test
    fun anAccountWhoseCheckFailedIsNotShownAsSending() =
        runTest {
            // #1314 review: a row left "sending" may be stale until the check succeeds, so nothing is counted.
            val sends = AccountSends(changed = {})
            val seen = mutableListOf<Set<Long>>()
            val offline: suspend (Long) -> Unit = { throw SyncFailure.Failed(SyncErrorKind.NETWORK) }
            sends.send(4, offline) { seen += sends.active.value }
            sends.send(4, ::recover) { seen += sends.active.value }
            assertEquals(listOf(emptySet(), setOf(4L)), seen)
        }

    @Test
    fun aSendThatLeavesAMessageSendingHasTheAccountCheckedAgain() =
        runTest {
            // #1947 review: a message left "sending" once the check had succeeded (its claim recorded nothing)
            // was never checked again in this process, so the loop woke every few minutes for nothing.
            val sends = AccountSends()
            var leftSending = true
            val leaving: suspend (Long) -> Int = { send(it).also { _ -> if (leftSending) sends.checkAgain(it) } }
            sends.send(1, ::recover, leaving)
            leftSending = false
            sends.send(1, ::recover, leaving)
            sends.send(1, ::recover, leaving)
            assertEquals(listOf("recover 1", "send 1", "recover 1", "send 1", "send 1"), log)
        }

    @Test
    fun anAccountCheckedAtStartUpIsCheckedAgainWhenASendLeavesAMessageSending() =
        runTest {
            val sends = AccountSends()
            sends.startUp(listOf(1), ::recover)
            log.clear()
            sends.send(1, ::recover) { send(it).also { _ -> sends.checkAgain(it) } }
            sends.send(1, ::recover, ::send)
            sends.send(1, ::recover, ::send)
            assertEquals(listOf("send 1", "recover 1", "send 1", "send 1"), log)
        }
}
