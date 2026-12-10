package app.mailcrane.ui.message

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.SystemClock
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.annotation.VisibleForTesting
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import app.mailcrane.R
import app.mailcrane.core.InlinePart
import java.io.ByteArrayInputStream

/** The scheme the core rewrites `cid:` images to (`mailcrane-cid://part/<content-id>`). */
const val CID_SCHEME = "mailcrane-cid"
private const val CID_HOST = "part"

/** Link schemes opened outside the app when tapped. Everything else does nothing. */
private val EXTERNAL_LINK_SCHEMES = setOf("https", "http", "mailto")

/**
 * A renderer stopped for memory again within this long of a silent reload of the same HTML is a loop: the notice
 * shows instead (#1802). Internal for tests.
 */
internal const val SILENT_RELOAD_WINDOW_MS = 30_000L
private const val NO_SILENT_RELOAD = -1L

/**
 * Shows sanitised message HTML (a complete document from the core) in a web view that can't run
 * JavaScript, can't read files, keeps no cookies, never navigates, and makes no network request
 * unless [allowRemote]; even then only `https:` images load, as the document's CSP allows.
 * `cid:` images come from [inlinePart]. Tapped links go to [onOpenLink]. If its renderer dies, a notice with Retry
 * takes its place (#1802).
 */
@Composable
fun SafeWebView(
    html: String,
    allowRemote: Boolean,
    inlinePart: (contentId: String) -> InlinePart?,
    onOpenLink: (Uri) -> Unit,
    modifier: Modifier = Modifier,
    darken: Boolean = false,
    pageLoad: Int = 0,
) {
    val fontScale = LocalDensity.current.fontScale
    val currentInlinePart by rememberUpdatedState(inlinePart)
    val currentOpenLink by rememberUpdatedState(onOpenLink)
    // The renderer died (#1802): the dead view leaves the composition at once (generation counts up, whatever the
    // HTML), so it's destroyed and never used again, even if new HTML arrives before the next frame. After a crash a
    // notice with Retry takes its place. When the system only stopped it to free memory, a new view loads the same
    // HTML at once, unless it already did so for this HTML in the last [SILENT_RELOAD_WINDOW_MS]: a message that keeps
    // running out of memory shows the notice rather than loop, while a stop hours later (the app in the background)
    // reloads silently again. Retry makes a new web view for the same HTML. The notice and the silent reload are per
    // HTML, across rotation.
    var generation by rememberSaveable { mutableIntStateOf(0) }
    var gone by rememberSaveable(html) { mutableStateOf(false) }
    var silentReloadAt by rememberSaveable(html) { mutableLongStateOf(NO_SILENT_RELOAD) }
    val onGone by rememberUpdatedState { crashed: Boolean ->
        generation++
        val now = SystemClock.elapsedRealtime()
        val justReloaded = silentReloadAt != NO_SILENT_RELOAD && now - silentReloadAt < SILENT_RELOAD_WINDOW_MS
        if (crashed || justReloaded) gone = true else silentReloadAt = now
    }
    if (gone) {
        RenderGoneNotice(
            modifier = modifier,
            onRetry = { gone = false },
        )
        return
    }
    // New HTML loads into the same view (the `tag` check below); only a dead renderer makes a new one.
    key(generation) {
        // The drawn content height, once known. Compose sizes the view to it, so the lazy list measures the row
        // again; the web view's own requestLayout only re-lays out its Android holder (#1383 QA, row 16). Saved, so
        // a card scrolled away and back starts at its height rather than growing again under the rows below it
        // (#1612 QA); a new document, or a new width or text size (a rotation), starts afresh: the height it saved
        // would never shrink to the page's new one.
        val width = LocalConfiguration.current.screenWidthDp
        val contentHeight = rememberSaveable(html, width, fontScale) { mutableIntStateOf(0) }
        val currentHeight by rememberUpdatedState(contentHeight)
        AndroidView(
            modifier = modifier.contentHeight { contentHeight.intValue },
            factory = { context ->
                ContentHeightWebView(context) { currentHeight.intValue = it }.apply {
                    fitToWidth(this)
                    layoutParams =
                        ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                    // Mail is designed for a white page, whatever the app theme.
                    setBackgroundColor(Color.WHITE)
                    webViewClient =
                        SafeWebViewClient(
                            inlinePart = { currentInlinePart(it) },
                            onOpenLink = { currentOpenLink(it) },
                            onRenderGone = { _, crashed -> onGone(crashed) },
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
                // A page load the view model asks for (images refused while the message was closed, #1612 QA)
                // loads the same HTML again, at the height it had.
                val document = html to pageLoad
                if (view.tag != document) {
                    view.tag = document
                    // A new document measures itself until it draws (its saved height is 0); the same one, back on
                    // screen in a new view, starts at the height it had.
                    view.loaded(knownHeight = contentHeight.intValue)
                    // No base URL: the page has an opaque origin and nothing to resolve relative URLs against.
                    view.loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
                }
            },
            onRelease = { it.destroy() },
        )
    }
}

/**
 * In place of a message web view whose renderer died (#1802): says so in plain words, with Retry (48 dp), in the
 * theme's colours rather than the white page's.
 */
@Composable
private fun RenderGoneNotice(
    modifier: Modifier,
    onRetry: () -> Unit,
) {
    Surface(
        modifier = modifier,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        contentColor = MaterialTheme.colorScheme.onSurface,
        shape = MaterialTheme.shapes.medium,
    ) {
        val text = stringResource(R.string.message_render_gone)
        Column(
            // A pane title: TalkBack announces the notice as it appears in place of the body, rather than the body
            // vanishing silently (a live region only speaks when a node already on screen changes).
            Modifier.padding(16.dp).semantics { paneTitle = text }.testTag("message-html-gone"),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(text, style = MaterialTheme.typography.bodyMedium)
            TextButton(
                onClick = onRetry,
                modifier = Modifier.heightIn(min = 48.dp).testTag("message-html-retry"),
            ) {
                Text(stringResource(R.string.message_list_retry))
            }
        }
    }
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
 * once per content height. A page sized to the view (a `height: 100%` table, `100vh`) draws the view's height plus
 * its own content at every layout, without ever drawing at the view's height: two overhangs in a row of the same
 * size, with no settled draw between them, size the view to that overhang, its own content, and [MAX_ASKS] is the
 * backstop. Pictures loading one by one settle at the view's height between steps, so they keep being reported
 * (#1383 self-review, #1612 review and QA).
 */
internal class ContentHeightWebView(
    context: Context,
    private val onContentHeight: (Int) -> Unit,
) : WebView(context) {
    private var askedFor = -1
    private var asks = 0
    private var lastOverhang = 0
    private var lastViewHeight = -1
    private var floor = 0

    /**
     * A new document: its heights are asked for afresh. [knownHeight] is the height it had in an earlier view (0 if
     * none), which the view starts at: until the page settles, a smaller draw (pictures not loaded yet) never shrinks
     * it, and a page that grows with the view, drawing twice it, stays there (#1612 self-review).
     */
    fun loaded(knownHeight: Int = 0) {
        askedFor = if (knownHeight > 0) knownHeight else -1
        asks = 0
        // As if it had drawn at that height in a view of none: the overhang a page that grows with the view repeats.
        lastOverhang = knownHeight
        lastViewHeight = if (knownHeight > 0) 0 else -1
        floor = knownHeight
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        if (reportsDraws) drew(computeVerticalScrollRange())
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
            // Back at a known height: the page fits it (a renderer never reports less than the view) until its
            // pictures load, and it is still the page it was then (#1612 self-review).
            if (floor > 0) return
            // Settled at the view's height: a page sized to the view never does, so later equal steps (pictures
            // of the same height loading one by one) are growth, not that loop (#1612 review).
            lastOverhang = 0
            lastViewHeight = viewHeight
            return
        }
        // Smaller than a known height (before layout): never shrinks the card it comes back as.
        if (content < floor) return
        floor = 0
        val overhang = content - viewHeight
        // The same draw again in the same view (a caret, a GIF frame, or a draw before the resize lands): nothing
        // new, whatever it was asked for then stands (#1612 self-review).
        if (overhang == lastOverhang && viewHeight == lastViewHeight) return
        // The view grew and the page with it, by the same overhang again, with no settled draw between: the page
        // draws the view's height plus this much, so this much is its own content (#1612 QA: 593 px cards had grown
        // to 1779).
        val grows = overhang > 0 && overhang == lastOverhang
        val wanted = if (grows) overhang else content
        lastOverhang = overhang
        lastViewHeight = viewHeight
        if (wanted == askedFor || asks >= MAX_ASKS) return
        askedFor = wanted
        asks++
        // After the draw, not on a view already scrolled away and released (destroyed), and not into a document
        // loaded since.
        val document = tag
        post { if (isAttachedToWindow && tag == document) onContentHeight(wanted) }
    }

    internal companion object {
        private const val MAX_ASKS = 32

        /**
         * Off in a test that stands in for the renderer: Robolectric's own draws report the view's height, which
         * would read as a settled page after every draw the test makes.
         */
        @VisibleForTesting
        @Volatile
        var reportsDraws = true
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
 * (then only `https:`), and never navigates: tapped links go to [onOpenLink]. A dead renderer goes to
 * [onRenderGone] (#1802), with whether it crashed (else the system stopped it to free memory); no default, so every
 * user of the client drops the dead view.
 */
open class SafeWebViewClient(
    private val inlinePart: (contentId: String) -> InlinePart?,
    private val onOpenLink: (Uri) -> Unit,
    private val onRenderGone: (view: WebView, crashed: Boolean) -> Unit,
) : WebViewClient() {
    /** Read on the web view's background thread. */
    @Volatile var allowRemote: Boolean = false

    /**
     * The renderer died (out of memory on a huge or hostile message, or killed by the system). Handled, so the app
     * isn't taken down with it (the default, false, kills the app: AGENTS.md §3). The view is unusable now:
     * [onRenderGone] must drop it and never touch it again.
     */
    override fun onRenderProcessGone(
        view: WebView,
        detail: RenderProcessGoneDetail?,
    ): Boolean {
        // No detail (never on a device, API 26+): taken for a crash, so a broken message isn't loaded again by itself.
        onRenderGone(view, detail?.didCrash() ?: true)
        return true
    }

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
