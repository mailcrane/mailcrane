package app.mailcrane.ui.message

import android.app.Application
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

// Whether an attachment asks before opening is the core's decision now (#1264), tested in Rust
// (`mailcrane_core::attachments`).
class AttachmentFilesTest {
    @Test
    fun saveAsRemovesOnlyAnEmptyDocument() =
        kotlinx.coroutines.runBlocking {
            // #2777 review: the picker hands back an existing file the user chose to replace; a save that wrote
            // nothing leaves it. Only an empty document (the picker's new one) goes, and one of unknown size stays.
            for ((size, removed) in listOf(0L to true, 12L to false, null to false)) {
                var deleted = false
                DocumentTarget(copier = { _, _ -> true }, size = { size }, delete = { deleted = true }).remove()
                assertEquals("size $size", removed, deleted)
            }
        }

    @Test
    fun saveAsRemovesADocumentACopyBeganWritingThenFailed() =
        kotlinx.coroutines.runBlocking {
            // #2969: a copy that failed after it began writing (a full disk) leaves a part-written file, whatever its
            // size; it goes, as an empty one does. One that failed before writing keeps the #2777 rule.
            for ((size, removed) in listOf(12L to true, null to true, 0L to true)) {
                var deleted = false
                val target =
                    DocumentTarget(
                        copier = { _, began ->
                            began()
                            false
                        },
                        size = { size },
                        delete = { deleted = true },
                    )
                assertFalse(target.copy(java.io.File("a.pdf")))
                target.remove()
                assertEquals("size $size", removed, deleted)
            }
            var deleted = false
            val untouched = DocumentTarget(copier = { _, _ -> false }, size = { 12L }, delete = { deleted = true })
            untouched.copy(java.io.File("a.pdf"))
            untouched.remove()
            assertFalse("nothing was written over the file it replaces", deleted)
        }

    @Test
    fun copyToDocumentSaysItBeganOnlyOnceBytesGoOut() {
        var began = 0
        val out = java.io.ByteArrayOutputStream()
        val watch = WriteWatch(out) { began++ }
        watch.write(ByteArray(4), 0, 0)
        assertEquals(0, began)
        watch.write(byteArrayOf(1, 2), 0, 2)
        watch.write(3)
        assertEquals(2, began)
        assertEquals(listOf<Byte>(1, 2, 3), out.toByteArray().toList())
        // #2969 review: a write that failed (a full disk) hasn't begun it, so an untouched replaced file stays.
        var failed = 0
        val full =
            WriteWatch(
                object : java.io.OutputStream() {
                    override fun write(b: Int): Unit = throw java.io.IOException("no space")

                    override fun write(
                        b: ByteArray,
                        off: Int,
                        len: Int,
                    ): Unit = throw java.io.IOException("no space")
                },
            ) { failed++ }
        assertThrows(java.io.IOException::class.java) { full.write(byteArrayOf(1), 0, 1) }
        assertThrows(java.io.IOException::class.java) { full.write(1) }
        assertEquals(0, failed)
    }

    @Test
    fun onlyDecryptedPartsAreProtected() {
        assertTrue(isProtectedPart("pgp/1.2"))
        assertFalse(isProtectedPart("1.2"))
        assertFalse(isProtectedPart("2.pgp/1"))
    }

    @Test
    fun sentAsShowsOnlyForARealRename() {
        assertFalse(sentAsDiffers("update.apk", "update.apk"))
        assertFalse(sentAsDiffers("update.apk", "update (2).apk"))
        assertFalse(sentAsDiffers("update", "update (12)"))
        assertTrue(sentAsDiffers("update.apk.", "update.apk"))
        assertTrue(sentAsDiffers(".html", "html"))
        assertFalse(sentAsDiffers("", "html"))
    }

    @Test
    fun startUpDeletesOnlyTheDecryptedFoldersLeftFromBefore() {
        // #526: a message open when the app stopped left its folder; this run's are kept.
        val cache =
            kotlin.io.path
                .createTempDirectory("attachments")
                .toFile()
        try {
            val root = protectedAttachmentRoot(cache)
            val left = java.io.File(root, "left").apply { mkdirs() }
            java.io.File(left, "a.pdf").writeText("x")
            left.setLastModified(1_000L)
            val current = java.io.File(root, "current").apply { mkdirs() }
            current.setLastModified(3_000L)
            clearProtectedAttachments(cache, startedAt = 2_000L)
            assertFalse(left.exists())
            assertTrue(current.exists())
        } finally {
            cache.deleteRecursively()
        }
    }

    @Test
    fun theDayOldClearLeavesFolders() {
        val cache =
            kotlin.io.path
                .createTempDirectory("attachments")
                .toFile()
        try {
            val old = java.io.File(cache, "old.pdf").apply { writeText("x") }
            old.setLastModified(0L)
            val folder = protectedAttachmentRoot(cache).apply { mkdirs() }
            folder.setLastModified(0L)
            clearOldAttachments(cache, now = 2L * 24 * 60 * 60 * 1000)
            assertFalse(old.exists())
            assertTrue(folder.exists())
        } finally {
            cache.deleteRecursively()
        }
    }
}

/**
 * `Intent.normalizeMimeType` is framework code, so this needs Robolectric: a plain JVM test would only see the
 * stub (#1262). The expected values are literals from its documented behaviour.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class IntentMimeTypeTest {
    @Test
    fun theIntentGetsALowerCaseTypeWithoutParameters() {
        assertEquals("text/html", intentMimeType("Text/HTML; charset=utf-8"))
        assertEquals("image/png", intentMimeType("  image/PNG "))
        assertEquals("application/pdf", intentMimeType("application/pdf"))
    }

    @Test
    fun aNonAsciiTypeIsNeverPassedOn() {
        // U+212A KELVIN SIGN is `k` to Android's lower-casing: the other app would get the package installer's
        // type without the core having checked it (#1547 review).
        assertEquals("application/octet-stream", intentMimeType("application/vnd.android.pacKage-archive"))
    }

    @Test
    fun aBlankTypeIsOctetStream() {
        assertEquals("application/octet-stream", intentMimeType(""))
        assertEquals("application/octet-stream", intentMimeType(" "))
    }

    @Test
    fun aHalfTypeIsOctetStream() {
        // The core keeps a sender's type as written even when it isn't a pair (#1696 self-review).
        for (half in listOf("pdf", "x-javascript", "/", "application/", "/pdf", "a/b/c")) {
            assertEquals(half, "application/octet-stream", intentMimeType(half))
        }
    }
}
