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
}
