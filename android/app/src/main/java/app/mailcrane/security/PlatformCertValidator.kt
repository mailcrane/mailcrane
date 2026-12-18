package app.mailcrane.security

import app.mailcrane.core.SmimeChainStatus
import app.mailcrane.core.SmimeChainUsage
import java.io.ByteArrayInputStream
import java.security.KeyStore
import java.security.cert.CertPathBuilder
import java.security.cert.CertPathBuilderException
import java.security.cert.CertStore
import java.security.cert.CertificateExpiredException
import java.security.cert.CertificateFactory
import java.security.cert.CertificateNotYetValidException
import java.security.cert.CollectionCertStoreParameters
import java.security.cert.PKIXBuilderParameters
import java.security.cert.PKIXCertPathBuilderResult
import java.security.cert.TrustAnchor
import java.security.cert.X509CertSelector
import java.security.cert.X509Certificate
import java.util.Date

/**
 * The platform's PKIX path check for S/MIME certificates (ADR 0015, #666): builds a path from the leaf (the chain's
 * first certificate) through any of the supplied ones (a message's chain is unordered and may hold extras) to an
 * anchor in `AndroidCAStore`, which includes the CAs the user installed.
 *
 * The chain comes from a message's sender, so this never throws, never fetches anything and treats a forged chain as
 * [SmimeChainStatus.UNTRUSTED] or [SmimeChainStatus.FAILED]: revocation is off (no CRL, no OCSP, no AIA), and anything
 * it can't run is `FAILED`. Results come from the path and exception classes, never messages.
 *
 * Key usage and `emailProtection` are checked in Rust (#667), not here.
 */
class PlatformCertValidator internal constructor(
    private val systemAnchors: () -> Set<TrustAnchor>,
    /** Extra trust anchors, for tests only (a fixture's test CA); never reachable through the FFI. */
    private val extraAnchors: List<X509Certificate>,
) {
    constructor() : this(::androidCaStore, emptyList())

    /**
     * Checks [chain] (DER, leaf first) at [at] (unix seconds: the verification time, not the message's date, ADR 0015
     * amendment). [usage] is accepted and not used: the platform path check is the same for both uses.
     */
    fun validate(
        chain: List<ByteArray>,
        at: Long,
        @Suppress("UNUSED_PARAMETER") usage: SmimeChainUsage,
    ): SmimeChainStatus =
        try {
            check(chain, at)
        } catch (e: Exception) {
            SmimeChainStatus.FAILED
        }

    private fun check(
        chain: List<ByteArray>,
        at: Long,
    ): SmimeChainStatus {
        if (chain.isEmpty() || chain.size > MAX_CERTIFICATES || at < 0 || at > MAX_SECONDS) {
            return SmimeChainStatus.FAILED
        }
        val factory = CertificateFactory.getInstance("X.509")
        val certificates =
            chain.map { der ->
                factory.generateCertificate(ByteArrayInputStream(der)) as? X509Certificate
                    ?: return SmimeChainStatus.FAILED
            }
        val anchors = systemAnchors() + extraAnchors.map { TrustAnchor(it, null) }
        if (anchors.isEmpty()) return SmimeChainStatus.FAILED
        val date = Date(at * 1000)
        val leaf = certificates.first()
        if (build(leaf, certificates, anchors, date) != null) return SmimeChainStatus.TRUSTED
        // No path at that time. Build again at a time inside every supplied certificate's validity (inside the
        // leaf's when they don't overlap): no path then means the chain is untrusted, whatever the time, so a
        // forged chain never reads as expired. With a path, the first certificate on it that's outside its
        // validity at [at] says which. Providers differ in whether a failed build says why, so this doesn't ask.
        val path = build(leaf, certificates, anchors, insideValidity(certificates)) ?: return SmimeChainStatus.UNTRUSTED
        val onPath = path.certPath.certificates.mapNotNull { it as? X509Certificate } + path.trustAnchor.trustedCert
        for (certificate in onPath.filterNotNull()) {
            try {
                certificate.checkValidity(date)
            } catch (e: CertificateExpiredException) {
                return SmimeChainStatus.EXPIRED
            } catch (e: CertificateNotYetValidException) {
                return SmimeChainStatus.NOT_YET_VALID
            }
        }
        return SmimeChainStatus.UNTRUSTED
    }

    /** A time inside every certificate's validity, or inside the leaf's (the first) when there's none. */
    private fun insideValidity(certificates: List<X509Certificate>): Date {
        val from = certificates.maxOf { it.notBefore.time }
        val to = certificates.minOf { it.notAfter.time }
        val leaf = certificates.first()
        return if (from <= to) {
            Date(from + (to - from) / 2)
        } else {
            Date(leaf.notBefore.time + (leaf.notAfter.time - leaf.notBefore.time) / 2)
        }
    }

    /** Builds a path for [leaf] at [date]; null when there's none. */
    private fun build(
        leaf: X509Certificate,
        certificates: List<X509Certificate>,
        anchors: Set<TrustAnchor>,
        date: Date,
    ): PKIXCertPathBuilderResult? {
        val selector = X509CertSelector().apply { certificate = leaf }
        val params =
            PKIXBuilderParameters(anchors, selector).apply {
                isRevocationEnabled = false
                this.date = date
                maxPathLength = MAX_CERTIFICATES
                addCertStore(CertStore.getInstance("Collection", CollectionCertStoreParameters(certificates)))
            }
        return try {
            CertPathBuilder.getInstance("PKIX").build(params) as? PKIXCertPathBuilderResult
        } catch (e: CertPathBuilderException) {
            null
        }
    }

    companion object {
        /** Core's limit on a chain's length (#665); never capped lower here. */
        private const val MAX_CERTIFICATES = 16

        /** Up to the year 9999, the latest time a certificate can name. */
        private const val MAX_SECONDS = 253_402_300_799L

        /** The system's CAs and the user's, as trust anchors. */
        private fun androidCaStore(): Set<TrustAnchor> {
            val store = KeyStore.getInstance("AndroidCAStore").apply { load(null) }
            return store
                .aliases()
                .toList()
                .mapNotNull { (store.getCertificate(it) as? X509Certificate)?.let { cert -> TrustAnchor(cert, null) } }
                .toSet()
        }
    }
}
