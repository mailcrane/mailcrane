package app.mailcrane.ui.message

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AttachmentFilesTest {
    @Test
    fun riskyTypesAskFirst() {
        for (name in listOf("app.apk", "SETUP.EXE", "page.html", "logo.svg", "run.js", "a.b.bat")) {
            assertTrue(name, isRiskyAttachment(name, "application/octet-stream"))
        }
        assertTrue(isRiskyAttachment("x", "application/vnd.android.package-archive"))
        assertTrue(isRiskyAttachment("x", "text/html"))
        for (name in listOf("photo.jpg", "report.pdf", "notes.txt", "noextension")) {
            assertFalse(name, isRiskyAttachment(name, "application/pdf"))
        }
    }

    @Test
    fun theCheckSeesTheNameTheFileIsSavedUnder() {
        // #1258: safe_filename saves each of these as a risky name, so each must ask first.
        val saved =
            listOf(
                "update.apk.",
                "update.ap\u200Bk",
                "page.html ",
                "page.svg. . ",
                "update.ap?k",
                "update.ap\r\nk",
                "dir/update.apk.",
                // A tag character (U+E0020), outside the BMP.
                "update.ap\uDB40\uDC20k",
            )
        for (name in saved) {
            assertTrue(name, isRiskyAttachment(name, "application/octet-stream"))
        }
        assertTrue(isRiskyAttachment("a.pdf", "application/xhtml+xml"))
        assertTrue(isRiskyAttachment("a.pdf", "Application/XHTML+XML; charset=utf-8"))
        assertTrue(isRiskyAttachment("a.pdf", "text/html; charset=utf-8"))
        // Still harmless: dots and blanks inside the name don't make an extension.
        for (name in listOf("report.pdf.", "notes. txt", "archive.tar.gz ")) {
            assertFalse(name, isRiskyAttachment(name, "application/pdf"))
        }
    }

    @Test
    fun theSendersNameStillCountsWhenCleaningDropsTheExtension() {
        // `.html` is saved as `html`: no extension on disk, but the sender called it HTML.
        assertTrue(asksBeforeOpening(".html", "html", "application/octet-stream"))
        assertTrue(asksBeforeOpening("update.apk.", "update.apk", "application/octet-stream"))
        assertTrue(asksBeforeOpening("a.pdf", "a.pdf", "application/xhtml+xml"))
        assertFalse(asksBeforeOpening("report.pdf", "report.pdf", "application/pdf"))
    }

    @Test
    fun onlyDecryptedPartsAreProtected() {
        assertTrue(isProtectedPart("pgp/1.2"))
        assertFalse(isProtectedPart("1.2"))
        assertFalse(isProtectedPart("2.pgp/1"))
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
