package app.mailcrane.ui.compose

import app.mailcrane.core.AccountSummary
import app.mailcrane.core.ComposeIdentity
import app.mailcrane.core.IdentitySummary
import app.mailcrane.ui.text.addressLabel
import app.mailcrane.ui.text.isSentAsName
import app.mailcrane.ui.text.ltrIsolate

/**
 * One line of compose's From picker (#1661): an account's own address, or one of a JMAP account's identities
 * (RFC 8621 §6), grouped under its account.
 */
data class FromChoice(
    val accountId: Long,
    /** The identity to send as; null for the account's own address (an IMAP account, or JMAP with none stored). */
    val identity: ComposeIdentity?,
    /** What the line shows: `Name <email>`, or the address alone, with bidi isolates (#1449). */
    val label: String,
    /** The account the line is under, shown above its identities when there is more than one account. */
    val group: String,
)

/**
 * `Name <email>`, or the address alone when there is no name; each part isolated (#1449). A name counts as the core
 * sends it ([isSentAsName]), so a name of only ZWSP or a Hangul filler shows as the address alone, as it goes out
 * (#2288 review, #2502).
 */
internal fun nameAndAddress(
    name: String,
    email: String,
): String = addressLabel(name, email, ::isSentAsName)

internal fun accountLabel(account: AccountSummary): String = nameAndAddress(account.displayName, account.email)

/**
 * The name From carries for an identity named [identityName] of [account]: its own, or the account's when the core
 * sends the identity's as no name ([isSentAsName]), as the core's `sender` does with `from_name(..).or(account_name)`
 * (#2502 review).
 */
private fun sentName(
    identityName: String,
    account: AccountSummary,
): String = identityName.takeIf(::isSentAsName) ?: account.displayName

/** An identity is listed by its address; `*@domain` is a pattern, never an address to pick. */
private fun IdentitySummary.pickable(): Boolean = !isWildcard && !email.startsWith("*")

internal fun same(
    a: ComposeIdentity?,
    b: ComposeIdentity?,
): Boolean = a?.identityId == b?.identityId && a?.email.equals(b?.email, ignoreCase = true)

/**
 * The From picker's lines: for each account that can send, its identities as `Name <email>` in the server's order,
 * or the account itself when it has none. A wildcard identity is never listed as an address; the address a reply
 * matched under it ([matchedAccountId]'s [matchedAddress]) is listed as that address, also after a switch away.
 */
internal fun fromChoicesOf(
    accounts: List<AccountSummary>,
    identities: Map<Long, List<IdentitySummary>>,
    matchedAccountId: Long?,
    matchedAddress: ComposeIdentity?,
): List<FromChoice> =
    accounts.flatMap { account ->
        val group = accountLabel(account)
        val stored = identities[account.id].orEmpty()
        val listed =
            stored.filter { it.pickable() }.map {
                FromChoice(
                    account.id,
                    ComposeIdentity(it.identityId, it.email),
                    nameAndAddress(sentName(it.name, account), it.email),
                    group,
                )
            }
        // The address a reply or draft matched under a wildcard: offered too, so it can be picked again after a switch.
        val matched =
            matchedAddress
                ?.takeIf { account.id == matchedAccountId && listed.none { c -> same(c.identity, it) } }
                ?.takeIf { !it.email.startsWith("*") }
                ?.let { chosen ->
                    val name = stored.firstOrNull { it.identityId == chosen.identityId }?.name.orEmpty()
                    FromChoice(account.id, chosen, nameAndAddress(name, chosen.email), group)
                }
        when {
            listed.isEmpty() && matched == null -> listOf(FromChoice(account.id, null, group, group))
            else -> listOfNotNull(matched) + listed
        }
    }

/** The line for what From is now: the chosen identity, else the account's own address. */
internal fun selectedFromOf(
    choices: List<FromChoice>,
    accounts: List<AccountSummary>,
    fromAccountId: Long?,
    identity: ComposeIdentity?,
): FromChoice? {
    choices.firstOrNull { it.accountId == fromAccountId && same(it.identity, identity) }?.let { return it }
    val account = accounts.firstOrNull { it.id == fromAccountId } ?: return null
    val group = accountLabel(account)
    return FromChoice(account.id, identity, identity?.email?.let(::ltrIsolate) ?: group, group)
}

/**
 * The account heading above line [index] of the From picker, or null for none. Once any account lists identities and
 * there is more than one account, every account's first line gets one, so a line without identities (an IMAP
 * account) never reads as one of the account above it (#1680 review).
 */
internal fun fromHeadingAt(
    choices: List<FromChoice>,
    index: Int,
): String? {
    val choice = choices.getOrNull(index) ?: return null
    val grouped = choices.distinctBy { it.accountId }.size > 1 && choices.any { it.identity != null }
    return choice.group.takeIf { grouped && choices.getOrNull(index - 1)?.accountId != choice.accountId }
}

/**
 * Whether the closed From field must name [selected]'s account too: a line in another account reads the same, so the
 * label alone doesn't say which account sends (#1680 review).
 */
internal fun fromNeedsAccount(
    choices: List<FromChoice>,
    selected: FromChoice,
): Boolean = choices.any { it.accountId != selected.accountId && it.label.equals(selected.label, ignoreCase = true) }

/** A Bcc entry's address, for matching an identity's entries: ignoring case. */
internal fun bccKey(c: RecipientChip): String = c.email.ifBlank { c.text }.lowercase()

/**
 * The Bcc entries after the identity changes to one with [newBcc] (#1661), and which of them the identity put there.
 * Only entries the old identity added ([added]) go, unless the new one has them too: an address the user typed
 * stays. The new identity's entries are added once. Shown in the field, so no copy goes out unseen.
 */
internal fun swapIdentityBcc(
    chips: List<RecipientChip>,
    added: Set<String>,
    newBcc: List<RecipientChip>,
): Pair<List<RecipientChip>, Set<String>> {
    val new = newBcc.map(::bccKey).toSet()
    val kept = chips.filter { bccKey(it) !in added || bccKey(it) in new }
    val present = kept.map(::bccKey).toSet()
    val adding = newBcc.filter { bccKey(it) !in present }.distinctBy(::bccKey)
    // Still the identity's: what it added before and still has, and what it adds now.
    val owned = (added intersect new) + adding.map(::bccKey)
    return kept + adding to owned
}
