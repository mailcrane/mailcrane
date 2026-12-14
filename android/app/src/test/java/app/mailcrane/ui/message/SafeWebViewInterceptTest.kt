package app.mailcrane.ui.message

import android.app.Application
import android.net.Uri
import app.mailcrane.core.InlinePart
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #1965: a main-frame load is only ever the page itself (`about:` or `data:`). Anything else would replace the
 * message with another page, so it's refused whatever the remote-content choice; sub-resources keep their rules.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class SafeWebViewInterceptTest {
    private fun client(allowRemote: Boolean) =
        SafeWebViewClient(
            inlinePart = { if (it == "logo") InlinePart("image/png", byteArrayOf(1, 2, 3)) else null },
            onOpenLink = {},
            onRenderGone = { _, _ -> },
        ).also { it.allowRemote = allowRemote }

    private fun status(
        url: String,
        mainFrame: Boolean,
        allowRemote: Boolean,
    ): Int? = client(allowRemote).intercept(Uri.parse(url), mainFrame)?.statusCode

    @Test
    fun aMainFrameHttpsPageIsBlockedWhateverTheChoice() {
        assertEquals(403, status("https://example.org/", mainFrame = true, allowRemote = true))
        assertEquals(403, status("https://example.org/", mainFrame = true, allowRemote = false))
        // The scheme is compared lower-cased.
        assertEquals(403, status("HTTPS://example.org/", mainFrame = true, allowRemote = true))
    }

    @Test
    fun aMainFrameHttpPageIsBlocked() {
        assertEquals(403, status("http://example.org/", mainFrame = true, allowRemote = true))
        assertEquals(403, status("http://example.org/", mainFrame = true, allowRemote = false))
    }

    @Test
    fun aRemoteImageStillFollowsTheChoice() {
        assertNull(status("https://example.org/a.png", mainFrame = false, allowRemote = true))
        assertEquals(403, status("https://example.org/a.png", mainFrame = false, allowRemote = false))
        // The default is a sub-resource, so existing callers keep their behaviour.
        assertNull(client(allowRemote = true).intercept(Uri.parse("https://example.org/a.png")))
    }

    @Test
    fun thePageItselfLoadsAsTheMainFrame() {
        for (allowRemote in listOf(true, false)) {
            assertNull(status("about:blank", mainFrame = true, allowRemote = allowRemote))
            assertNull(status("about:blank#x", mainFrame = true, allowRemote = allowRemote))
            assertNull(status("about:srcdoc", mainFrame = true, allowRemote = allowRemote))
            assertNull(status("data:text/html;charset=utf-8,%3Cp%3EHi", mainFrame = true, allowRemote = allowRemote))
            assertNull(status("DATA:text/html,x", mainFrame = true, allowRemote = allowRemote))
        }
    }

    @Test
    fun aCidPartIsNeverAPage() {
        assertEquals(403, status("$CID_SCHEME://part/logo", mainFrame = true, allowRemote = true))
        assertEquals(403, status("$CID_SCHEME://part/logo", mainFrame = true, allowRemote = false))
        // As an image it's still served.
        assertEquals(200, status("$CID_SCHEME://part/logo", mainFrame = false, allowRemote = false))
    }

    @Test
    fun anyOtherMainFrameIsBlocked() {
        assertEquals(403, status("file:///etc/hosts", mainFrame = true, allowRemote = true))
        assertEquals(403, status("javascript:alert(1)", mainFrame = true, allowRemote = true))
    }
}
