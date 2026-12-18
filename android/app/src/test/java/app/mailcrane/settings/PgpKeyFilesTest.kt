package app.mailcrane.settings

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Test

/** #2491: what a saved key is written as, and what the import picker offers, are two different types. */
class PgpKeyFilesTest {
    @Test
    fun aSavedKeyIsOctetStreamSoTheProviderKeepsTheAscName() {
        // A type the documents provider knows an extension for (application/pgp-keys is ".key") makes
        // "<KEYID>-public.asc.key"; for octet-stream it appends none, as for a saved attachment.
        assertEquals("application/octet-stream", PGP_SAVE_MIME)
        assertNotEquals("application/pgp-keys", PGP_SAVE_MIME)
    }

    @Test
    fun theImportPickerStillOffersKeyFiles() {
        assertEquals("application/pgp-keys", PGP_FILE_TYPES.first())
        assertEquals("*/*", PGP_FILE_TYPES.last())
    }
}
