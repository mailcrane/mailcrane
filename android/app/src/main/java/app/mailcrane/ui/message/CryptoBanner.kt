package app.mailcrane.ui.message

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.CannotDecryptReason
import app.mailcrane.core.CryptoCoverage
import app.mailcrane.core.CryptoEncryption
import app.mailcrane.core.CryptoSignature
import app.mailcrane.core.CryptoStatus
import app.mailcrane.core.MessageDetail
import app.mailcrane.ui.text.ltrIsolate
import app.mailcrane.ui.theme.LocalMailcraneExtendedColors
import app.mailcrane.ui.theme.MailcraneExtendedColors

/** How a [CryptoBanner] looks (#529). Only [POSITIVE] is ever drawn as good news. */
internal enum class CryptoTone { POSITIVE, NEUTRAL, WARNING, ERROR }

/**
 * What a [CryptoBanner] says (#529): [title] with [titleArg] (the sender's address, or a key id), an optional [detail]
 * line, and the signer's [fingerprint] (upper-case hex) when there is one.
 */
internal data class CryptoBannerModel(
    val tone: CryptoTone,
    @StringRes val title: Int,
    val titleArg: String? = null,
    @StringRes val detail: Int? = null,
    val fingerprint: String? = null,
    /** The body's key opens after the screen lock: the banner offers Unlock (#2764). */
    val unlockable: Boolean = false,
)

/**
 * The banner for [message]'s protection: [cryptoBannerOf] naming the address its signature was checked against
 * (`cryptoSender`, #2702). A key is on file for an address, so this is never `from.email`, which shows only the real
 * domain, or nothing, for an address that claims another organisation. The core leaves `cryptoSender` blank for such
 * an address (#2861 review), so the banner names no one and is never positive.
 */
internal fun cryptoBannerFor(message: MessageDetail): CryptoBannerModel? =
    cryptoBannerOf(message.crypto, message.cryptoSender.trim())

/**
 * The banner for [status] (#529's truth table and docs/encryption.md's reading rules), or null for a message with no
 * protection. [sender] names the From address in the text (blank when the message has none). Positive only for a
 * decrypted message whose whole content is signed by the key on file for its sender, never otherwise.
 *
 * A valid signature by a key not on file for the sender is a warning. docs/encryption.md makes an unconfirmed key
 * neutral and another address's key a warning, but the core's `onFileForSender` can't tell the two apart (#526's
 * [Binding][app.mailcrane.core.CryptoSignature.Valid]), so the banner takes the stricter one.
 */
internal fun cryptoBannerOf(
    status: CryptoStatus?,
    sender: String,
): CryptoBannerModel? {
    if (status == null) return null
    val encrypted =
        when (val e = status.encryption) {
            is CryptoEncryption.CannotDecrypt -> return cannotDecrypt(e.reason)
            CryptoEncryption.Decrypted -> true
            CryptoEncryption.None -> false
        }
    val signed = signatureBanner(status.signature, sender, encrypted)
    // Partly protected: the signature and the encryption say nothing about what sits beside the protected part. A
    // problem with the signature itself (bad, revoked, unknown key and so on) still says what it is.
    if (status.coverage == CryptoCoverage.PARTIAL && signed?.tone?.isProblem != true) {
        return CryptoBannerModel(CryptoTone.WARNING, R.string.pgp_banner_partial, detail = encryptedDetail(encrypted))
    }
    return signed
}

private fun signatureBanner(
    signature: CryptoSignature,
    sender: String,
    encrypted: Boolean,
): CryptoBannerModel? =
    when (signature) {
        CryptoSignature.None ->
            if (encrypted) CryptoBannerModel(CryptoTone.NEUTRAL, R.string.pgp_banner_encrypted_unsigned) else null
        is CryptoSignature.Valid ->
            when {
                // No From address: nothing to name, and nothing a key could be on file for.
                !signature.onFileForSender && sender.isBlank() ->
                    CryptoBannerModel(
                        CryptoTone.WARNING,
                        R.string.pgp_banner_not_on_file_no_sender,
                        detail = encryptedDetail(encrypted),
                        fingerprint = signature.fingerprint,
                    )
                !signature.onFileForSender ->
                    CryptoBannerModel(
                        CryptoTone.WARNING,
                        R.string.pgp_banner_not_on_file,
                        titleArg = sender,
                        detail = encryptedDetail(encrypted),
                        fingerprint = signature.fingerprint,
                    )
                // No address to name (#2702): a title without one, never "Signed by " and nothing. And never
                // positive (#2861 review): a blank sender is also one the reader hides or marks (a claim of another
                // organisation, a hidden character, padding), which a green shield must not vouch for.
                encrypted ->
                    CryptoBannerModel(
                        if (sender.isBlank()) CryptoTone.NEUTRAL else CryptoTone.POSITIVE,
                        if (sender.isBlank()) {
                            R.string.pgp_banner_encrypted_signed_no_sender
                        } else {
                            R.string.pgp_banner_encrypted_signed
                        },
                        titleArg = sender.takeUnless { it.isBlank() },
                        fingerprint = signature.fingerprint,
                    )
                else ->
                    CryptoBannerModel(
                        CryptoTone.NEUTRAL,
                        if (sender.isBlank()) R.string.pgp_banner_signed_no_sender else R.string.pgp_banner_signed,
                        titleArg = sender.takeUnless { it.isBlank() },
                        fingerprint = signature.fingerprint,
                    )
            }
        is CryptoSignature.UnknownKey ->
            CryptoBannerModel(
                CryptoTone.NEUTRAL,
                if (signature.keyId == null) R.string.pgp_banner_unknown_key else R.string.pgp_banner_unknown_key_id,
                titleArg = signature.keyId?.let(::groupedFingerprint),
                detail = encryptedDetail(encrypted),
            )
        is CryptoSignature.KeyExpired -> warning(R.string.pgp_banner_key_expired, signature.fingerprint, encrypted)
        is CryptoSignature.KeyRevoked -> warning(R.string.pgp_banner_key_revoked, signature.fingerprint, encrypted)
        is CryptoSignature.Expired -> warning(R.string.pgp_banner_signature_expired, signature.fingerprint, encrypted)
        is CryptoSignature.WeakHash -> warning(R.string.pgp_banner_weak_hash, signature.fingerprint, encrypted)
        CryptoSignature.Unreadable -> warning(R.string.pgp_banner_unreadable, null, encrypted)
        is CryptoSignature.Bad ->
            CryptoBannerModel(
                CryptoTone.ERROR,
                R.string.pgp_banner_bad,
                detail = encryptedDetail(encrypted),
                fingerprint = signature.fingerprint,
            )
    }

private fun warning(
    @StringRes title: Int,
    fingerprint: String?,
    encrypted: Boolean,
) = CryptoBannerModel(CryptoTone.WARNING, title, detail = encryptedDetail(encrypted), fingerprint = fingerprint)

private fun encryptedDetail(encrypted: Boolean): Int? = R.string.pgp_banner_was_encrypted.takeIf { encrypted }

/** One error per reason; no content is shown for any of them (#529). */
private fun cannotDecrypt(reason: CannotDecryptReason): CryptoBannerModel =
    CryptoBannerModel(
        CryptoTone.ERROR,
        R.string.pgp_banner_cannot_decrypt,
        unlockable = reason == CannotDecryptReason.AUTHENTICATION_REQUIRED,
        detail =
            when (reason) {
                CannotDecryptReason.NO_SECRET_KEY -> R.string.pgp_cannot_decrypt_no_secret_key
                CannotDecryptReason.KEYS_UNAVAILABLE -> R.string.pgp_cannot_decrypt_keys_unavailable
                CannotDecryptReason.AUTHENTICATION_REQUIRED -> R.string.pgp_cannot_decrypt_authentication_required
                CannotDecryptReason.NOT_INTEGRITY_PROTECTED -> R.string.pgp_cannot_decrypt_not_integrity_protected
                CannotDecryptReason.MALFORMED -> R.string.pgp_cannot_decrypt_malformed
                CannotDecryptReason.OVER_LIMIT -> R.string.pgp_cannot_decrypt_over_limit
                CannotDecryptReason.UNSUPPORTED -> R.string.pgp_cannot_decrypt_unsupported
                CannotDecryptReason.KEY_DAMAGED -> R.string.pgp_cannot_decrypt_key_damaged
                CannotDecryptReason.PASSPHRASE_ONLY -> R.string.pgp_cannot_decrypt_passphrase_only
            },
    )

/** [hex] in groups of 4 characters, upper-case (#529): `ABCD 1234 …`. Anything that isn't hex is left out. */
internal fun groupedFingerprint(hex: String): String =
    hex
        .filter(::isHex)
        .uppercase()
        .chunked(4)
        .joinToString(" ")

/** [fingerprint]'s long key id (RFC 9580 §5.5.4), grouped: what the banner shows when it isn't a problem. */
internal fun shortFingerprint(fingerprint: String): String = groupedFingerprint(shortFingerprintHex(fingerprint))

/**
 * What TalkBack reads for a fingerprint (#529): one group at a time, separated by commas so each is read as its own
 * word, never as one long word.
 */
internal fun spokenFingerprint(hex: String): String = groupedFingerprint(hex).split(' ').joinToString(", ")

/**
 * The status of a protected message (#529), drawn outside the message's content, in native UI, so the content can't
 * imitate it. Shown only behind the crypto flag; [model] null shows nothing. A body whose key waits for the screen
 * lock offers Unlock, [onUnlock] (#2764), when it's given; it's spoken with the banner and is its click action.
 */
@Composable
internal fun CryptoBanner(
    model: CryptoBannerModel?,
    onUnlock: (() -> Unit)? = null,
) {
    if (model == null) return
    val unlock = onUnlock?.takeIf { model.unlockable }
    val unlockLabel = stringResource(R.string.pgp_unlock_action)
    val (container, content) =
        cryptoToneColors(model.tone, MaterialTheme.colorScheme, LocalMailcraneExtendedColors.current)
    val title =
        if (model.titleArg != null) {
            stringResource(model.title, ltrIsolate(model.titleArg))
        } else {
            stringResource(model.title)
        }
    val detail = model.detail?.let { stringResource(it) }
    // A problem is checked against Contacts' keys, so it gets the whole fingerprint: a 64-bit key id is easy to
    // forge (RFC 9580 §5.5.4). Good news and neutral states keep the key id (#2032 review).
    val fingerprint =
        model.fingerprint?.let {
            if (model.tone.isProblem) {
                groupedFingerprint(
                    it,
                )
            } else {
                shortFingerprint(it)
            }
        }
    val spoken =
        listOfNotNull(
            stringResource(toneLabel(model.tone)),
            title,
            detail,
            fingerprint?.let { stringResource(R.string.pgp_fingerprint_spoken, spokenFingerprint(it)) },
            unlock?.let { unlockLabel },
        ).joinToString(". ")
    Surface(
        color = container,
        contentColor = content,
        shape = MaterialTheme.shapes.medium,
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp, vertical = 8.dp)
                .testTag(cryptoBannerTag(model.tone))
                .clearAndSetSemantics {
                    contentDescription = spoken
                    if (unlock != null) {
                        onClick(label = unlockLabel) {
                            unlock()
                            true
                        }
                    }
                },
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp), modifier = Modifier.padding(16.dp)) {
            if (model.tone == CryptoTone.NEUTRAL) {
                // Not good news, so no shield: an unknown key or an unsigned message is neither safe nor a problem.
                Spacer(Modifier.size(20.dp))
            } else {
                Icon(
                    painter =
                        painterResource(
                            if (model.tone == CryptoTone.POSITIVE) R.drawable.ic_mc_shield else R.drawable.ic_mc_error,
                        ),
                    contentDescription = null,
                    modifier = Modifier.size(20.dp),
                    tint = content,
                )
            }
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(title, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.Bold)
                detail?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
                fingerprint?.let {
                    Text(
                        fingerprintLine(it),
                        style = MaterialTheme.typography.bodyMedium,
                        fontFamily = FontFamily.Monospace,
                    )
                }
                // A text button keeps the 48 dp touch target (P8).
                unlock?.let {
                    TextButton(
                        onClick = it,
                        colors = ButtonDefaults.textButtonColors(contentColor = content),
                        modifier = Modifier.testTag(CRYPTO_UNLOCK_TAG),
                    ) { Text(unlockLabel) }
                }
            }
        }
    }
}

/** The crypto banner's Unlock button (#2764). */
internal const val CRYPTO_UNLOCK_TAG = "crypto-unlock"

/** [tone]'s container and content colours. */
internal fun cryptoToneColors(
    tone: CryptoTone,
    scheme: ColorScheme,
    brand: MailcraneExtendedColors,
): Pair<Color, Color> =
    when (tone) {
        // Both fixed, not scheme roles: dynamic colour could make a warning look like good news (#2032 review).
        CryptoTone.POSITIVE -> brand.successContainer to brand.onSuccessContainer
        CryptoTone.NEUTRAL -> scheme.surfaceContainerHigh to scheme.onSurface
        CryptoTone.WARNING -> brand.warningContainer to brand.onWarningContainer
        CryptoTone.ERROR -> scheme.errorContainer to scheme.onErrorContainer
    }

/**
 * A grouped fingerprint as drawn: isolated left to right, so an all-digit key id keeps its group order in an RTL
 * locale, while its lines still align with the banner's other text (#2032 review).
 */
internal fun fingerprintLine(grouped: String): String = ltrIsolate(grouped)

private val CryptoTone.isProblem: Boolean get() = this == CryptoTone.WARNING || this == CryptoTone.ERROR

/**
 * The long key id: a v4 key's is the last 64 bits of its 160-bit fingerprint (RFC 9580 §5.5.4.2), a v6 key's the
 * first 64 bits of its 256-bit one (§5.5.4.3). Anything else (a bare key id) is shown as it is, up to 16.
 */
private fun shortFingerprintHex(fingerprint: String): String {
    val hex = fingerprint.filter(::isHex)
    return if (hex.length == V6_FINGERPRINT_HEX) hex.take(KEY_ID_HEX) else hex.takeLast(KEY_ID_HEX)
}

private const val KEY_ID_HEX = 16
private const val V6_FINGERPRINT_HEX = 64

private fun isHex(c: Char): Boolean = c in '0'..'9' || c in 'a'..'f' || c in 'A'..'F'

@StringRes
private fun toneLabel(tone: CryptoTone): Int =
    when (tone) {
        CryptoTone.POSITIVE -> R.string.pgp_tone_positive
        CryptoTone.NEUTRAL -> R.string.pgp_tone_neutral
        CryptoTone.WARNING -> R.string.pgp_tone_warning
        CryptoTone.ERROR -> R.string.pgp_tone_error
    }

/** The banner's test tag, by tone: `crypto-banner-positive` and so on. */
internal fun cryptoBannerTag(tone: CryptoTone): String = "crypto-banner-" + tone.name.lowercase()
