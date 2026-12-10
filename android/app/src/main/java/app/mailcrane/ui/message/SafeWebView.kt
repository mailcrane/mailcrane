package app.mailcrane.ui.message

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.annotation.VisibleForTesting
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.viewinterop.AndroidView
import app.mailcrane.core.InlinePart
import java.io.ByteArrayInputStream

/** The scheme the core rewrites `cid:` images to (`mailcrane-cid://part/<content-id>`). */
const val CID_SCHEME = "mailcrane-cid"
private const val CID_HOST = "part"

/** Link schemes opened outside the app when tapped. Everything else does nothing. */
private val EXTERNAL_LINK_SCHEMES = setOf("https", "http", "mailto")

/**
 * Shows sanitised message HTML (a complete document from the core) in a web view that can't run
 * JavaScript, can't read files, keeps no cookies, never navigates, and makes no network request
 * unless [allowRemote]; even then only `https:` images load, as the document's CSP allows.
 * `cid:` images come from [inlinePart]. Tapped links go to [onOpenLink].
 */
@Composable
fun SafeWebView(
    html: String,
    allowRemote: Boolean,
    inlinePart: (contentId: String) -> InlinePart?,
    onOpenLink: (Uri) -> Unit,
    modifier: Modifier = Modifier,
    darken: Boolean = false,
) {
    val fontScale = LocalDensity.current.fontScale
    val currentInlinePart by rememberUpdatedState(inlinePart)
    val currentOpenLink by rememberUpdatedState(onOpenLink)
    // The drawn content height, once known. Compose sizes the view to it, so the lazy list measures the row
    // again; the web view's own requestLayout only re-lays out its Android holder (#1383 QA, row 16).
    var contentHeight by remember { mutableIntStateOf(0) }
    AndroidView(
        modifier = modifier.contentHeight { contentHeight },
        factory = { context ->
            ContentHeightWebView(context) { contentHeight = it }.apply {
                fitToWidth(this)
                layoutParams =
                    ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                // Mail is designed for a white page, whatever the app theme.
                setBackgroundColor(Color.WHITE)
                webViewClient =
                    SafeWebViewClient(
                        inlinePart = { currentInlinePart(it) },
                        onOpenLink = { currentOpenLink(it) },
                    )
            }
        },
        update = { view ->
            lockDown(view, allowRemote, fontScale)
            // "Dark message bodies": the system darkens the page (Android 13+; the activity theme is dark).
            // Otherwise mail keeps the white page it was designed for.
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                view.settings.isAlgorithmicDarkeningAllowed = darken
            }
            view.setBackgroundColor(if (darken) Color.TRANSPARENT else Color.WHITE)
            (view.webViewClient as? SafeWebViewClient)?.allowRemote = allowRemote
            if (view.tag != html) {
                view.tag = html
                view.loaded()
                // The new document measures itself until it draws, not at the old one's height.
                contentHeight = 0
                // No base URL: the page has an opaque origin and nothing to resolve relative URLs against.
                view.loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
            }
        },
        onRelease = { it.destroy() },
    )
}

/** Measures at [height] px once it's known (above 0), within the incoming constraints; until then as it would. */
private fun Modifier.contentHeight(height: () -> Int): Modifier =
    layout { measurable, constraints ->
        val known = height()
        val placeable =
            if (known > 0) {
                val h = known.coerceIn(constraints.minHeight, constraints.maxHeight)
                measurable.measure(constraints.copy(minHeight = h, maxHeight = h))
            } else {
                measurable.measure(constraints)
            }
        layout(placeable.width, placeable.height) { placeable.place(0, 0) }
    }

/**
 * A web view that reports its drawn content height to [onContentHeight] whenever it differs from the view's
 * height (#1383 QA): the HTML, its pictures and its fonts settle after the first measure, and in a lazy list the
 * row would otherwise keep the first height, cutting the message off or drawing it over the rows below. Reports
 * once per content height. A page sized to the view (`min-height: 100vh`) grows by the same amount with every
 * layout without ever drawing at the view's height: three overhangs in a row of the same size, with no settled
 * draw between them, stop the reports for that document, and [MAX_ASKS] is the backstop. Pictures loading one by
 * one settle at the view's height between steps, so they keep being reported (#1383 self-review, #1612 review).
 */
internal class ContentHeightWebView(
    context: Context,
    private val onContentHeight: (Int) -> Unit,
) : WebView(context) {
    private var askedFor = -1
    private var asks = 0
    private var lastOverhang = 0
    private var sameOverhang = 0

    /** A new document: its heights are asked for afresh. */
    fun loaded() {
        askedFor = -1
        asks = 0
        lastOverhang = 0
        sameOverhang = 0
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        drew(computeVerticalScrollRange())
    }

    /**
     * The page drew at [content] px tall in a view [viewHeight] px tall. Separate from [onDraw] so a test can stand
     * in for the renderer (and for the view layout Robolectric doesn't run).
     */
    @VisibleForTesting
    internal fun drew(
        content: Int,
        viewHeight: Int = height,
    ) {
        if (content == viewHeight) {
            // Settled at the view's height: a page sized to the view never does, so later equal steps (pictures
            // of the same height loading one by one) are growth, not that loop (#1612 review).
            lastOverhang = 0
            sameOverhang = 0
            return
        }
        if (content == askedFor || asks >= MAX_ASKS || sameOverhang >= 2) return
        val overhang = content - viewHeight
        sameOverhang = if (overhang == lastOverhang) sameOverhang + 1 else 0
        lastOverhang = overhang
        if (sameOverhang < 2) {
            askedFor = content
            asks++
            // After the draw, and not on a view already scrolled away and released (destroyed).
            post { if (isAttachedToWindow) onContentHeight(content) }
        }
    }

    private companion object {
        const val MAX_ASKS = 32
    }
}

/**
 * Shows mail laid out wider than the screen (fixed-width newsletters, often 600 px) zoomed out to the
 * screen's width instead of cut off on the right (#342). Layout only: no setting that [lockDown]
 * applies changes, and zooming by hand stays off.
 */
fun fitToWidth(view: WebView) {
    view.settings.apply {
        // Honour the document's viewport (the device width) and shrink wider content to fit it.
        useWideViewPort = true
        loadWithOverviewMode = true
    }
}

/**
 * Applies every safety setting. Called whenever [allowRemote] or the font scale changes, so it only
 * ever loosens network access, never the rest.
 */
@SuppressLint("SetJavaScriptEnabled") // Sets it to false.
fun lockDown(
    view: WebView,
    allowRemote: Boolean,
    fontScale: Float = 1f,
) {
    view.settings.apply {
        javaScriptEnabled = false
        javaScriptCanOpenWindowsAutomatically = false
        allowFileAccess = false
        allowContentAccess = false
        domStorageEnabled = false
        databaseEnabled = false
        setGeolocationEnabled(false)
        setSupportMultipleWindows(false)
        mediaPlaybackRequiresUserGesture = true
        blockNetworkLoads = !allowRemote
        // Not blockNetworkImage: it also stops `mailcrane-cid:` images. Remote images are already
        // stopped by blockNetworkLoads, the request filter and the page's CSP.
        blockNetworkImage = false
        // Off (#617, and in the manifest): Safe Browsing's lookups send URL hash prefixes to Google, a
        // connection ADR 0006 doesn't allow. Scripts, file and content access and cookies are already off,
        // requests are filtered, and links open only in the user's own browser, which has its own checks.
        safeBrowsingEnabled = false
        cacheMode = WebSettings.LOAD_NO_CACHE
        setSupportZoom(false)
        builtInZoomControls = false
        displayZoomControls = false
        // Follow the system font size, like the rest of the screen.
        textZoom = (fontScale * 100).toInt().coerceIn(50, 300)
    }
    CookieManager.getInstance().apply {
        // No other web view in the app needs cookies.
        setAcceptCookie(false)
        setAcceptThirdPartyCookies(view, false)
    }
}

/**
 * Serves `mailcrane-cid:` images, blocks every other request unless remote content is allowed
 * (then only `https:`), and never navigates: tapped links go to [onOpenLink].
 */
open class SafeWebViewClient(
    private val inlinePart: (contentId: String) -> InlinePart?,
    private val onOpenLink: (Uri) -> Unit,
) : WebViewClient() {
    /** Read on the web view's background thread. */
    @Volatile var allowRemote: Boolean = false

    override fun shouldInterceptRequest(
        view: WebView,
        request: WebResourceRequest,
    ): WebResourceResponse? = intercept(request.url)

    /** The response for [url]: null lets the web view load it. Public for tests. */
    fun intercept(url: Uri): WebResourceResponse? =
        when (url.scheme?.lowercase()) {
            CID_SCHEME -> serveCid(url)
            // The page itself and inline `data:` images; neither touches the network.
            "data", "about" -> null
            "https" -> if (allowRemote) null else blocked()
            else -> blocked()
        }

    private fun serveCid(url: Uri): WebResourceResponse {
        if (url.host != CID_HOST) return blocked()
        val contentId = url.pathSegments.singleOrNull() ?: return blocked()
        val part =
            try {
                inlinePart(contentId)
            } catch (_: RuntimeException) {
                null
            } ?: return blocked(404, "Not Found")
        return WebResourceResponse(part.mimeType, null, 200, "OK", emptyMap(), ByteArrayInputStream(part.bytes))
    }

    override fun shouldOverrideUrlLoading(
        view: WebView,
        request: WebResourceRequest,
    ): Boolean {
        // Only a tap on a link opens anything; a page can't send the user elsewhere by itself.
        if (request.hasGesture()) openExternally(request.url)
        return true
    }

    private fun openExternally(url: Uri) {
        if (url.scheme?.lowercase() in EXTERNAL_LINK_SCHEMES) onOpenLink(url)
    }
}

private fun blocked(
    status: Int = 403,
    reason: String = "Forbidden",
) = WebResourceResponse("text/plain", "utf-8", status, reason, emptyMap(), ByteArrayInputStream(ByteArray(0)))
