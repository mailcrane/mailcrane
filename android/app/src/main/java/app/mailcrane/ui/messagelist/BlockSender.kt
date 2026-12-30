package app.mailcrane.ui.messagelist

import android.content.res.Resources
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.BlockApplied
import app.mailcrane.core.BlockCandidate
import app.mailcrane.core.BlockChoice
import app.mailcrane.core.BlockCore
import app.mailcrane.core.BlockFailure
import app.mailcrane.core.BlockedSenderKind
import app.mailcrane.ui.components.PendingEvents
import app.mailcrane.ui.text.ltrIsolate
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/** What "Block sender" did (#3025), carried by its Undo offer: [undoBlocked] takes [applied] back. */
data class BlockedUndo(
    val applied: BlockApplied,
    /** How many senders were chosen; the snackbar names [display] only for one. */
    val count: Int,
    val kind: BlockedSenderKind,
    val display: String,
)

/** Whether [choice] is this sender or their domain, with no message that isn't among theirs. */
internal fun BlockCandidate.offers(choice: BlockChoice): Boolean =
    choice.accountId == accountId &&
        choice.value == (if (choice.kind == BlockedSenderKind.DOMAIN) domain else address) &&
        messageIds.containsAll(choice.messageIds)

/** The offer's block part for [choices], which the core [applied]; [candidates] give the name to show. */
internal fun blockedUndo(
    applied: BlockApplied,
    choices: List<BlockChoice>,
    candidates: List<BlockCandidate>,
): BlockedUndo {
    val first = choices.first()
    val display =
        candidates.firstNotNullOfOrNull {
            when (first.value) {
                it.address -> it.addressDisplay
                it.domain -> it.domainDisplay
                else -> null
            }
        }
    return BlockedUndo(applied, choices.size, first.kind, display ?: first.value)
}

/** "Blocked ann@example.org", "Blocked everyone at example.org" or "Blocked 3 senders". */
internal fun blockedText(
    resources: Resources,
    blocked: BlockedUndo,
): String =
    when {
        blocked.count > 1 -> resources.getQuantityString(R.plurals.block_sender_done_many, blocked.count, blocked.count)
        blocked.kind == BlockedSenderKind.DOMAIN ->
            resources.getString(R.string.block_sender_done_domain, ltrIsolate(blocked.display))
        else -> resources.getString(R.string.block_sender_done, ltrIsolate(blocked.display))
    }

/** Why the core refused to block, in plain words; nothing was changed. */
internal fun blockRefusalText(failure: BlockFailure): Int =
    when (failure) {
        is BlockFailure.NoTrash -> R.string.block_sender_no_trash
        is BlockFailure.OwnAddress -> R.string.block_sender_own_address
        is BlockFailure.SharedDomain -> R.string.block_sender_shared_domain
        is BlockFailure.TooMany -> R.string.block_sender_too_many
        is BlockFailure.Invalid -> R.string.block_sender_invalid
        is BlockFailure.Messages -> R.string.block_sender_messages_gone
        is BlockFailure.Storage -> R.string.block_sender_failed
    }

/**
 * The Undo of a block, the same from the list, a conversation and search (#3025): unblocks and moves the messages
 * back, and says so in [notices] when it couldn't do all of it. [onDone] runs once the messages are back.
 */
internal fun ViewModel.undoBlocked(
    core: BlockCore,
    blocked: BlockedUndo,
    notices: PendingEvents<Int>,
    onDone: () -> Unit = {},
): Job =
    viewModelScope.launch {
        val result =
            try {
                core.undoBlock(blocked.applied)
            } catch (_: BlockFailure) {
                notices.post(R.string.block_sender_undo_failed)
                return@launch
            }
        onDone()
        val moves = result.moves
        val someStayed = blocked.applied.messageIds.isNotEmpty() && (moves.undone == 0u || moves.tooLate > 0u)
        when {
            result.stillBlocked && someStayed ->
                notices.post(R.string.block_sender_undo_still_blocked_too_late)
            result.stillBlocked -> notices.post(R.string.block_sender_undo_still_blocked)
            // Nothing had moved (already in Trash): unblocking was all there was to undo.
            blocked.applied.messageIds.isEmpty() -> Unit
            moves.undone == 0u -> notices.post(R.string.block_sender_undo_too_late)
            moves.tooLate > 0u -> notices.post(R.string.bulk_undo_partly_late)
        }
    }

/**
 * [candidates] as they were when the sheet opened: a sync may read them again meanwhile (#3025), and the rows must not
 * change under a finger, nor the sheet close and come back. Blocking is refused if what is selected, or a message, changed since.
 */
@Composable
internal fun rememberOffered(candidates: List<BlockCandidate>): List<BlockCandidate> {
    var offered by remember { mutableStateOf(candidates) }
    // Opened before the first read, as after the system ended the app.
    if (offered.isEmpty() && candidates.isNotEmpty()) offered = candidates
    return offered
}

/**
 * Asks whom to block (#3025): the address, or everyone at its domain where the core offers that. Always the real
 * address, never the display name, which the sender chooses. For several senders, each is listed with its own choice of
 * the domain, and one button blocks them all. [accountNames] are the accounts' addresses by id: with more than one,
 * the sheet says whose list the sender goes on.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun BlockSenderSheet(
    candidates: List<BlockCandidate>,
    accountNames: Map<Long, String>,
    onBlock: (List<BlockChoice>) -> Unit,
    onDismiss: () -> Unit,
) {
    // Fully open at once: half open, the Block button for several senders is below the edge of a small screen.
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        modifier = Modifier.testTag(BLOCK_SENDER_SHEET),
        sheetState = sheetState,
    ) {
        BlockSenderSheetContent(candidates, accountNames, onBlock)
    }
}

@Composable
internal fun BlockSenderSheetContent(
    candidates: List<BlockCandidate>,
    accountNames: Map<Long, String>,
    onBlock: (List<BlockChoice>) -> Unit,
) {
    // Scrolls: 20 senders, or large text, don't fit.
    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(bottom = 16.dp)) {
        Text(
            stringResource(if (candidates.size > 1) R.string.block_senders_title else R.string.block_sender_action),
            style = MaterialTheme.typography.titleMedium,
            modifier = Modifier.padding(horizontal = 24.dp, vertical = 8.dp).semantics { heading() },
        )
        Text(
            stringResource(R.string.block_sender_explain),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 24.dp).padding(bottom = 8.dp),
        )
        val single = candidates.singleOrNull()
        if (single != null) {
            OneSender(single, accountName(single, accountNames), onBlock)
        } else {
            SeveralSenders(candidates, accountNames, onBlock)
        }
    }
}

/** The account to name for [candidate]: only when there is more than one. */
private fun accountName(
    candidate: BlockCandidate,
    accountNames: Map<Long, String>,
): String? = accountNames[candidate.accountId]?.takeIf { accountNames.size > 1 }

private fun BlockCandidate.blockAddress() = BlockChoice(accountId, BlockedSenderKind.ADDRESS, address, messageIds)

private fun BlockCandidate.blockDomain(domain: String) =
    BlockChoice(accountId, BlockedSenderKind.DOMAIN, domain, messageIds)

/** One sender: a tap on the address, or on its domain, blocks at once (with Undo). */
@Composable
private fun OneSender(
    candidate: BlockCandidate,
    account: String?,
    onBlock: (List<BlockChoice>) -> Unit,
) {
    account?.let { AccountLine(it, Modifier.padding(horizontal = 24.dp).padding(bottom = 8.dp)) }
    BlockRow(
        text = stringResource(R.string.block_sender_address, ltrIsolate(candidate.addressDisplay)),
        spoken = spoken(R.string.block_sender_address, candidate.addressDisplay, candidate.address),
        tag = BLOCK_ADDRESS,
    ) { onBlock(listOf(candidate.blockAddress())) }
    candidate.domain?.let { domain ->
        val display = candidate.domainDisplay ?: domain
        BlockRow(
            text = stringResource(R.string.block_sender_domain, ltrIsolate(display)),
            spoken = spoken(R.string.block_sender_domain, display, domain),
            tag = BLOCK_DOMAIN,
        ) { onBlock(listOf(candidate.blockDomain(domain))) }
    }
}

@Composable
private fun BlockRow(
    text: String,
    spoken: String?,
    tag: String,
    onClick: () -> Unit,
) {
    ListItem(
        headlineContent = {
            Text(text, modifier = if (spoken == null) Modifier else Modifier.semantics { contentDescription = spoken })
        },
        colors = ListItemDefaults.colors(containerColor = Color.Transparent),
        modifier = Modifier.heightIn(min = 48.dp).clickable(role = Role.Button, onClick = onClick).testTag(tag),
    )
}

@Composable
private fun SeveralSenders(
    candidates: List<BlockCandidate>,
    accountNames: Map<Long, String>,
    onBlock: (List<BlockChoice>) -> Unit,
) {
    // The senders whose whole domain is ticked, by [key]; kept over a rotation.
    var wholeDomain by rememberSaveable { mutableStateOf(emptyList<String>()) }
    for (candidate in candidates) {
        val name = candidate.addressDisplay
        val spokenName = spokenAddress(name, candidate.address)
        Text(
            ltrIsolate(name),
            style = MaterialTheme.typography.bodyLarge,
            modifier =
                Modifier
                    .padding(horizontal = 24.dp)
                    .padding(top = 12.dp)
                    .then(if (spokenName == null) Modifier else Modifier.semantics { contentDescription = spokenName }),
        )
        accountName(candidate, accountNames)?.let { AccountLine(it, Modifier.padding(horizontal = 24.dp)) }
        candidate.domain?.let { domain ->
            val display = candidate.domainDisplay ?: domain
            val key = candidate.key()
            val checked = key in wholeDomain
            val label = spoken(R.string.block_sender_everyone_at, display, domain)
            ListItem(
                headlineContent = {
                    Text(
                        stringResource(R.string.block_sender_everyone_at, ltrIsolate(display)),
                        modifier =
                            if (label == null) Modifier else Modifier.semantics { contentDescription = label },
                    )
                },
                trailingContent = { Checkbox(checked = checked, onCheckedChange = null) },
                colors = ListItemDefaults.colors(containerColor = Color.Transparent),
                modifier =
                    Modifier
                        .padding(horizontal = 8.dp)
                        .toggleable(value = checked, role = Role.Checkbox) { on ->
                            wholeDomain = if (on) wholeDomain + key else wholeDomain - key
                        }.testTag("$BLOCK_DOMAIN-${candidate.address}"),
            )
        }
    }
    Button(
        onClick = {
            onBlock(
                candidates.map { c ->
                    c.domain?.takeIf { c.key() in wholeDomain }?.let(c::blockDomain) ?: c.blockAddress()
                },
            )
        },
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 24.dp, vertical = 16.dp)
                .heightIn(min = 48.dp)
                .testTag(BLOCK_ALL),
    ) {
        Text(pluralStringResource(R.plurals.block_senders_button, candidates.size, candidates.size))
    }
}

private fun BlockCandidate.key() = "$accountId $address"

@Composable
private fun AccountLine(
    account: String,
    modifier: Modifier,
) {
    Text(
        stringResource(R.string.block_sender_account, ltrIsolate(account)),
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = modifier,
    )
}

/** [text] about [display] as TalkBack says it, with the ASCII form after it; null when they're the same. */
@Composable
private fun spoken(
    text: Int,
    display: String,
    stored: String,
): String? = spokenAddress(display, stored)?.let { stringResource(text, it) }

/**
 * What TalkBack says for an address or domain with international letters: as shown, then as mail carries it
 * (`xn--…`), as two that look alike differ there. Null when they're the same: the text itself is read.
 */
@Composable
internal fun spokenAddress(
    display: String,
    stored: String,
): String? = if (display == stored) null else stringResource(R.string.block_sender_with_ascii, display, stored)

internal const val BLOCK_SENDER_SHEET = "block-sender-sheet"
internal const val BLOCK_ADDRESS = "block-address"
internal const val BLOCK_DOMAIN = "block-domain"
internal const val BLOCK_ALL = "block-all"
