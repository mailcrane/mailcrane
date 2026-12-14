package app.mailcrane.ui.message

import android.accessibilityservice.AccessibilityServiceInfo
import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.SystemClock
import android.view.ViewGroup
import android.view.accessibility.AccessibilityManager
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
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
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
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.layout
import androidx.compose.ui.node.CompositionLocalConsumerModifierNode
import androidx.compose.ui.node.ModifierNodeElement
import androidx.compose.ui.node.currentValueOf
import androidx.compose.ui.node.requireLayoutCoordinates
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.relocation.BringIntoViewModifierNode
import androidx.compose.ui.relocation.bringIntoView
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import app.mailcrane.R
import app.mailcrane.core.InlinePart
import kotlinx.coroutines.delay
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
    /**
     * Whether the view has its page's height yet (#2225 QA, #2272): [LaidOut.PENDING] from a new page, or a [pageLoad]
     * that loads it again, until it's drawn; [LaidOut.DONE] for a page back on screen held at the height it had, and
     * for the notice of a dead renderer; [LaidOut.TIMED_OUT] for a page not drawn in time that has no height yet.
     */
    onLaidOut: (LaidOut) -> Unit = {},
) {
    val fontScale = LocalDensity.current.fontScale
    val currentInlinePart by rememberUpdatedState(inlinePart)
    val currentOnLaidOut by rememberUpdatedState(onLaidOut)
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
        // The notice has its own height.
        SideEffect { currentOnLaidOut(LaidOut.DONE) }
        RenderGoneNotice(
            modifier = modifier,
            onRetry = { gone = false },
        )
        return
    }
    // New HTML loads into the same view (the `tag` check below); only a dead renderer makes a new one.
    key(generation) {
        // The web view takes its page's height itself (#1612 QA, root fix): it's measured WRAP_CONTENT, never at a
        // fixed height, so Chromium lays the page out against a zero-height viewport (a `100vh` or `height: 100%`
        // page can't grow with the view) and measures it at its content's height, which can shrink as well as grow.
        // When that changes, its requestLayout reaches Compose, which measures the row again. The last height is
        // saved only as a placeholder: a card scrolled away and back, or loaded again, starts at the height it had
        // instead of growing under the rows below it, until its page is drawn (#1612 QA). A new document, or a new
        // width or text size (a rotation), has none.
        val width = LocalConfiguration.current.screenWidthDp
        // The key, not only the inputs: a saved value comes back after the activity is recreated whatever its inputs
        // (#1612 self-review), so a rotation would bring the portrait height back as the landscape card's.
        val lastHeight =
            rememberSaveable(html, width, fontScale, key = "webHeight:$width:$fontScale:${html.hashCode()}") {
                mutableIntStateOf(0)
            }
        val placeholder = remember(html, width, fontScale) { mutableIntStateOf(0) }
        // The height the view last laid itself out at. Compose reads it when it measures the row, so a page that grows
        // or shrinks resizes the row even when the view system lays the web view out on its own and its requestLayout
        // never reaches Compose (#1612 QA: on vm1 a card stayed 801 px while its page was 6061, and a drag past those
        // 801 px dropped it off the list).
        val laidOut = remember(html, width, fontScale) { mutableIntStateOf(0) }
        // True while the view settles after it's attached (#1612 QA, the jump on row 17): a view the list attaches
        // again first lays its page out at the zoomed-out overview scale (33815 px, then 135261, for a 6061 px page),
        // and a row that took those heights, as the list's anchor, shrank by ~128k px and threw the list 11 rows on.
        var settling by remember(html, width, fontScale) { mutableStateOf(false) }
        // Whether the page that set [lastHeight] loaded remote images (#2225 self-review): a card back on screen
        // whose page now loads without them (a trusted sender's images held again) isn't at the height it had.
        val lastHeightRemote =
            rememberSaveable(html, width, fontScale, key = "webHeightRemote:$width:$fontScale:${html.hashCode()}") {
                mutableStateOf(false)
            }
        // Whether [lastHeight] came from a drawn page (#2225 review): a new page saves its heights as it loads (text
        // first, then images that grow it), so one scrolled away before its draw comes back at a partial height. It's
        // held at that height, but isn't laid out at once at it: only once its page is drawn.
        val lastHeightDrawn =
            rememberSaveable(html, width, fontScale, key = "webHeightDrawn:$width:$fontScale:${html.hashCode()}") {
                mutableStateOf(false)
            }
        // Whether the page loaded last is drawn. Read by [onHeight], so kept beside [lastHeight] rather than per load.
        val pageDrawn = remember(html, width, fontScale) { mutableStateOf(false) }
        // Whether this load's page shows: its first frame is on screen (#2272), and a layout of it since then has a
        // height ([shownHeight], #2272 review), so a card isn't seen at its header's height alone.
        var committed by remember(html, width, fontScale, pageLoad) { mutableStateOf(false) }
        var shownHeight by remember(html, width, fontScale, pageLoad) { mutableStateOf(false) }
        val onHeight by rememberUpdatedState { px: Int ->
            laidOut.intValue = px
            if (committed && px > 0) shownHeight = true
            // A height under the placeholder is a page still loading: not saved, so a card scrolled away before its
            // page is drawn comes back at its whole height, not that partial one (#1612 self-review).
            if (px >= placeholder.intValue) {
                lastHeight.intValue = px
                lastHeightRemote.value = allowRemote
                lastHeightDrawn.value = pageDrawn.value
                placeholder.intValue = 0
            }
        }
        // Whether the view has its page's height yet (#2225 QA), for onLaidOut: at once for a page back on screen that
        // had one, loading as it did then (held at it while it loads again); for a new one, once its page is drawn,
        // the view has settled (its height then reaches the row), and [MessageWebView.SETTLE_MS] more have passed for
        // the list to take it (#2225 self-review: the view can settle for up to [MessageWebView.SETTLE_MAX_MS] after
        // the draw). A page the view model loads again while it's on screen (a trusted sender's images released once
        // the card is seen, #2225 review) is a new page too: it grows with its images.
        // If its page isn't drawn within [MessageWebView.DRAW_MAX_MS] of this load being composed, it's timed out
        // (#2225 review, #2272): the cards below it no longer wait for it, so a page never drawn doesn't hold them
        // unseen (unread, their images held) for ever, though they then count as seen at places it may still push them
        // down from. It doesn't count as seen itself until its page shows ([committed]: its first frame is on screen,
        // and a layout since then has a height, [shownHeight]), then laid out [MessageWebView.SETTLE_MS] after that
        // height, as a drawn page is once settled: a drawn page is only told once every subresource has loaded,
        // so a page whose text shows but whose remote images load slowly shows. A height alone isn't its page showing
        // (#2272 self-review): a view loading new HTML still has the old page's, and a page can lay out at a pixel and
        // never paint. A page that never shows stays timed out: a sender controls whether its page ever draws, and the
        // card's header alone isn't the message seen.
        val firstPageLoad = remember(html, width, fontScale) { pageLoad }
        var drawn by remember(html, width, fontScale, pageLoad) { mutableStateOf(false) }
        var laidOutPage by remember(html, width, fontScale, pageLoad) {
            mutableStateOf(
                if (
                    pageLoad == firstPageLoad &&
                    lastHeight.intValue > 0 &&
                    lastHeightDrawn.value &&
                    lastHeightRemote.value == allowRemote
                ) {
                    LaidOut.DONE
                } else {
                    LaidOut.PENDING
                },
            )
        }
        LaunchedEffect(html, width, fontScale, pageLoad, drawn, shownHeight, settling, laidOutPage) {
            val shows = drawn || (shownHeight && laidOutPage == LaidOut.TIMED_OUT)
            if (laidOutPage == LaidOut.DONE || !shows || settling) return@LaunchedEffect
            delay(MessageWebView.SETTLE_MS)
            laidOutPage = LaidOut.DONE
        }
        LaunchedEffect(html, width, fontScale, pageLoad, laidOutPage) {
            if (laidOutPage != LaidOut.PENDING) return@LaunchedEffect
            delay(MessageWebView.DRAW_MAX_MS)
            laidOutPage = LaidOut.TIMED_OUT
        }
        // Read here, so a change composes again and is told.
        val laidOutNow = laidOutPage
        SideEffect { currentOnLaidOut(laidOutNow) }
        val onPageShown by rememberUpdatedState {
            placeholder.intValue = 0
            drawn = true
            pageDrawn.value = true
            // The height saved last is now the drawn page's, unless it was a placeholder's (none saved for this load).
            if (lastHeight.intValue > 0) lastHeightDrawn.value = true
        }
        val onPageCommitted by rememberUpdatedState { committed = true }
        val onSettling by rememberUpdatedState { now: Boolean -> settling = now }
        AndroidView(
            modifier =
                modifier.scrolledOnlyByHand().heldOrAtLeast(
                    // While it settles after being attached: exactly the height it had, its first layouts cut off.
                    held = { if (settling) placeholder.intValue.takeIf { it > 0 } ?: lastHeight.intValue else 0 },
                    // Otherwise at least that height while its page loads again, and at least its last layout's.
                    minHeight = { maxOf(placeholder.intValue, laidOut.intValue) },
                ),
            factory = { context ->
                MessageWebView(
                    context,
                    onSettling = { onSettling(it) },
                    onDrawn = { onPageShown() },
                    onCommitted = { onPageCommitted() },
                ) {
                    onHeight(it)
                }.apply {
                    fitToWidth(this)
                    layoutParams =
                        ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                    // Mail is designed for a white page, whatever the app theme.
                    setBackgroundColor(Color.WHITE)
                    webViewClient =
                        object : SafeWebViewClient(
                            inlinePart = { currentInlinePart(it) },
                            onOpenLink = { currentOpenLink(it) },
                            onRenderGone = { _, crashed -> onGone(crashed) },
                        ) {
                            // The document whose load last started: a load that finishes after a newer one started
                            // (a page load the view model asked for) isn't taken for the newer page (#1612
                            // self-review).
                            private var started: Any? = null

                            override fun onPageStarted(
                                view: WebView,
                                url: String?,
                                favicon: Bitmap?,
                            ) {
                                super.onPageStarted(view, url, favicon)
                                started = view.tag
                            }

                            // The page loaded last shows: its first frame is on screen, its subresources perhaps
                            // still loading (#2272). Not one whose load a newer one replaced.
                            override fun onPageCommitVisible(
                                view: WebView,
                                url: String?,
                            ) {
                                super.onPageCommitVisible(view, url)
                                if (started == view.tag) (view as? MessageWebView)?.pageCommitted()
                            }

                            override fun onPageFinished(
                                view: WebView,
                                url: String?,
                            ) {
                                super.onPageFinished(view, url)
                                // Once the finished page is drawn (its pictures loaded), the view's own height is
                                // the page's: the placeholder goes, even if the page is now shorter.
                                val document = started
                                if (document != view.tag) return
                                view.postVisualStateCallback(
                                    0,
                                    object : WebView.VisualStateCallback() {
                                        override fun onComplete(requestId: Long) {
                                            if (view.tag == document) (view as? MessageWebView)?.pageDrawn()
                                        }
                                    },
                                )
                            }
                        }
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
                    pageDrawn.value = false
                    // The same document, back on screen in a new view or loaded again, holds the height it had
                    // until it's drawn; a new one has none (0).
                    placeholder.intValue = lastHeight.intValue
                    // Held at that height until its page is drawn, however long it loads (#1612 QA, 6699db5: a page
                    // loading for more than the settle time came out of it before its zoomed-out layouts).
                    if (lastHeight.intValue > 0) (view as? MessageWebView)?.loadingAtKnownHeight()
                    // A new document (nothing saved for it yet) has its height told at the next layout, even if it
                    // takes the old page's (#1612 self-review). The same one loaded again keeps its placeholder.
                    if (lastHeight.intValue == 0) view.reportAgain()
                    // No base URL: the page has an opaque origin and nothing to resolve relative URLs against.
                    view.loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
                }
            },
            // Out of the hierarchy first, destroyed after this frame (#2253): never while a frame can draw it.
            onRelease = { releaseWebView(it) },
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

/**
 * Keeps the list around a message from scrolling when its page asks for part of itself to be shown (#1612 QA): a
 * web view (Chromium, or its accessibility tree once a service such as uiautomator reads it) asks for a rectangle on
 * screen, and Compose scrolls the conversation or the reader to it, so one slow drag on a tall card skipped the rest
 * of it. In touch mode the list moves by the user's hand only. With touch exploration on (TalkBack), another
 * accessibility service the user turned on (Switch Access, Voice Access: #1612 review), or a keyboard moving focus
 * (not in touch mode), the request still scrolls, so the link focus moves to comes on screen.
 */
private fun Modifier.scrolledOnlyByHand(): Modifier = this then ScrolledOnlyByHandElement

private data object ScrolledOnlyByHandElement : ModifierNodeElement<ScrolledOnlyByHandNode>() {
    override fun create() = ScrolledOnlyByHandNode()

    override fun update(node: ScrolledOnlyByHandNode) = Unit
}

private class ScrolledOnlyByHandNode :
    Modifier.Node(),
    BringIntoViewModifierNode,
    CompositionLocalConsumerModifierNode {
    override suspend fun bringIntoView(
        childCoordinates: LayoutCoordinates,
        boundsProvider: () -> Rect?,
    ) {
        val accessibility = currentValueOf(LocalContext).getSystemService(AccessibilityManager::class.java)
        if (currentValueOf(LocalView).isInTouchMode && !movesFocus(accessibility)) return
        val mine = requireLayoutCoordinates()
        bringIntoView {
            boundsProvider()?.let { Rect(mine.localPositionOf(childCoordinates, it.topLeft), it.size) }
        }
    }
}

/**
 * True when a service may move focus to part of a page: touch exploration, or any accessibility service the user turned
 * on. A test's UiAutomation (uiautomator) has no installed service behind it (no resolve info), so it doesn't count:
 * it reads the page's accessibility tree, which is what made the page ask to be shown in the first place.
 */
private fun movesFocus(accessibility: AccessibilityManager?): Boolean =
    accessibility != null &&
        (
            accessibility.isTouchExplorationEnabled ||
                accessibility.isEnabled &&
                accessibility
                    .getEnabledAccessibilityServiceList(AccessibilityServiceInfo.FEEDBACK_ALL_MASK)
                    .any { it.resolveInfo != null }
        )

/**
 * Exactly [held] px tall while that is above 0, the view clipped to it whatever height it lays itself out at (#1612
 * QA); otherwise at least [minHeight] px (while above 0), and as it measures. Always within the incoming constraints.
 */
private fun Modifier.heldOrAtLeast(
    held: () -> Int,
    minHeight: () -> Int,
): Modifier =
    clipToBounds().layout { measurable, constraints ->
        val placeable = measurable.measure(constraints)
        val hold = held()
        val height =
            if (hold > 0) {
                hold.coerceIn(constraints.minHeight, constraints.maxHeight)
            } else {
                maxOf(placeable.height, minHeight().coerceIn(constraints.minHeight, constraints.maxHeight))
            }
        layout(placeable.width, height) { placeable.place(0, 0) }
    }

/**
 * A message web view that tells [onHeight] its height whenever a layout gives it a new one (#1612 QA): measured
 * WRAP_CONTENT, that is its page's content height. Once attached it settles first: until its layouts have stopped
 * changing its height for [SETTLE_MS], it tells none of them, and [onSettling] says so. A view attached again lays
 * its page out at the zoomed-out overview scale before its own (#1612 QA: 33815 px, then 135261, for a 6061 px page),
 * all within ~80 ms.
 */
internal class MessageWebView(
    context: Context,
    private val onSettling: (Boolean) -> Unit = {},
    private val onDrawn: () -> Unit = {},
    private val onCommitted: () -> Unit = {},
    private val onHeight: (Int) -> Unit,
) : WebView(context) {
    /** The height last told to onHeight, in px. */
    private var reported = 0

    /** The height of the last layout, told or not, in px. */
    private var latest = 0

    private var settling = false

    /**
     * True from a load at a height the card already had until that page is drawn (#1612 QA, 6699db5): it settles
     * only after that, since the page's zoomed-out layouts come once it loads, which can take longer than [SETTLE_MS].
     */
    private var awaitingDraw = false

    /**
     * True once the view is laid out at a width since it was attached (#1612 QA, d1531fe). The list composes and
     * measures a card ahead of time (prefetch) without laying it out: its settle timers start only once it's on screen,
     * so its zoomed-out layouts there are still held, however long it waited.
     */
    private var placed = false

    private val settled: Runnable =
        Runnable {
            removeCallbacks(settleDeadline)
            settling = false
            onSettling(false)
            if (latest > 0 && latest != reported) {
                reported = latest
                onHeight(latest)
            }
        }

    /** A page that never stops changing height (pictures one after another) settles anyway (#1612 self-review). */
    private val settleDeadline: Runnable =
        Runnable {
            if (awaitingDraw) {
                // Never drawn in time: it settles as an attached view does, not on whatever its last layout was.
                awaitingDraw = false
                if (settling) {
                    postDelayed(settled, SETTLE_MS)
                    postDelayed(settleDeadline, SETTLE_MAX_MS)
                }
            } else if (settling) {
                settled.run()
            }
        }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        // Laid out again even at an unchanged size, so [placed] is set once it's on screen and the timers start.
        requestLayout()
        startSettling()
    }

    /** Its page loads again at the height the card had: it settles only once that page is drawn ([pageDrawn]). */
    fun loadingAtKnownHeight() {
        awaitingDraw = true
        if (isAttachedToWindow) startSettling()
    }

    /**
     * The page loaded last shows, its first frame on screen (#2272): [onCommitted] is told, and the next layout tells
     * [onHeight] its height even if unchanged (#2272 self-review), so a page whose height came before its frame, and
     * stays, is told it after the frame.
     */
    fun pageCommitted() {
        onCommitted()
        reportAgain()
    }

    /** The page loaded last is drawn: [onDrawn] is told, and a view waiting for it starts to settle once placed. */
    fun pageDrawn() {
        onDrawn()
        if (!awaitingDraw) return
        awaitingDraw = false
        if (settling && placed) {
            removeCallbacks(settled)
            removeCallbacks(settleDeadline)
            postDelayed(settled, SETTLE_MS)
            postDelayed(settleDeadline, SETTLE_MAX_MS)
        }
    }

    private fun startSettling() {
        settling = true
        onSettling(true)
        removeCallbacks(settled)
        removeCallbacks(settleDeadline)
        if (placed) startTimers()
    }

    private fun startTimers() {
        if (awaitingDraw) {
            // A page that's never drawn (a stuck renderer) doesn't hold the card for ever.
            postDelayed(settleDeadline, DRAW_MAX_MS)
        } else {
            postDelayed(settled, SETTLE_MS)
            postDelayed(settleDeadline, SETTLE_MAX_MS)
        }
    }

    override fun onDetachedFromWindow() {
        placed = false
        removeCallbacks(settled)
        removeCallbacks(settleDeadline)
        // Not held while detached (#1612 self-review): attached again, it settles again.
        if (settling) {
            settling = false
            onSettling(false)
        }
        super.onDetachedFromWindow()
    }

    /** Settles again as a view the list attaches again does, its page already loaded (#1612 QA, the jump). */
    @VisibleForTesting
    internal fun attachedAgainForTest() = onAttachedToWindow()

    /**
     * As a card the list composed and measured ahead of time (prefetch): attached, its layouts not yet on screen, until
     * this is set back to false. Robolectric lays out every attached view, so a test can't leave one unplaced.
     */
    @VisibleForTesting
    internal var offScreenForTest = false
        set(value) {
            field = value
            if (value) placed = false
        }

    /** Changes the stand-in page height with no layout at all (#1612 self-review): only something else lays it out. */
    @VisibleForTesting
    internal fun pageHeightUnseenForTest(px: Int) {
        stand = px
    }

    /**
     * Stands in for the renderer's content height in a test (Robolectric has none); -1 measures as a web view does.
     * Setting it lays the view out again, as the renderer does when its page's height changes.
     */
    @VisibleForTesting
    internal var contentHeightForTest
        get() = stand
        set(value) {
            stand = value
            requestLayout()
        }
    private var stand = -1

    /**
     * Lays the view out at a page of [px] by itself, with no requestLayout (#1612 QA): as on a device, where the view
     * system measured and laid out a web view whose page grew and Compose was never told.
     */
    @VisibleForTesting
    internal fun layOutByItselfForTest(px: Int) {
        stand = px
        val across = MeasureSpec.makeMeasureSpec(width, MeasureSpec.EXACTLY)
        measure(across, MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED))
        layout(left, top, right, top + measuredHeight)
    }

    /** The next layout tells [onHeight] its height, even if unchanged (a new document of the same height). */
    fun reportAgain() {
        reported = 0
        requestLayout()
    }

    override fun onMeasure(
        widthMeasureSpec: Int,
        heightMeasureSpec: Int,
    ) {
        val stand = stand
        if (stand < 0) {
            super.onMeasure(widthMeasureSpec, heightMeasureSpec)
        } else {
            setMeasuredDimension(MeasureSpec.getSize(widthMeasureSpec), resolveSize(stand, heightMeasureSpec))
        }
    }

    override fun onLayout(
        changed: Boolean,
        l: Int,
        t: Int,
        r: Int,
        b: Int,
    ) {
        super.onLayout(changed, l, t, r, b)
        if (!placed && r - l > 0 && !offScreenForTest) {
            placed = true
            if (settling) startTimers()
        }
        val height = b - t
        if (height <= 0) return
        val moved = height != latest
        latest = height
        if (settling) {
            // Still changing: settles that long after this layout instead (once its page is drawn).
            if (moved && !awaitingDraw) {
                removeCallbacks(settled)
                postDelayed(settled, SETTLE_MS)
            }
        } else if (height != reported) {
            reported = height
            onHeight(height)
        }
    }

    companion object {
        /** How long a view's layouts must leave its height alone before it counts as settled, in ms. */
        const val SETTLE_MS = 250L

        /** The longest a view settles after it's attached, however often its height changes, in ms. */
        const val SETTLE_MAX_MS = 1_000L

        /** The longest a view waits for a page loading at a known height to be drawn before it settles, in ms. */
        const val DRAW_MAX_MS = 5_000L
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
        noteRendererGone(view)
        // A view already released (#2253) is waiting to be destroyed: nobody shows it, so nobody is told.
        if (isReleased(view)) return true
        // No detail (never on a device, API 26+): taken for a crash, so a broken message isn't loaded again by itself.
        onRenderGone(view, detail?.didCrash() ?: true)
        return true
    }

    override fun shouldInterceptRequest(
        view: WebView,
        request: WebResourceRequest,
    ): WebResourceResponse? = intercept(request.url, request.isForMainFrame)

    /**
     * The response for [url]: null lets the web view load it. Public for tests. A [mainFrame] load is only ever the
     * page itself, `about:` or `data:` (it's loaded with `loadDataWithBaseURL(null, ...)`): anything else would
     * replace the message with another page, and Android asks [shouldOverrideUrlLoading] about no POST navigation,
     * so it's refused here whatever [allowRemote] says (#1965). The refusal is an empty 403 page, not the stranger's
     * page: the CSP's `form-action 'none'` is what keeps the message itself on screen.
     */
    fun intercept(
        url: Uri,
        mainFrame: Boolean = false,
    ): WebResourceResponse? =
        when (val scheme = url.scheme?.lowercase()) {
            // The page itself and inline `data:` images; neither touches the network.
            "data", "about" -> null
            // A cid part is never a page.
            else -> if (mainFrame) blocked() else subResource(url, scheme)
        }

    private fun subResource(
        url: Uri,
        scheme: String?,
    ): WebResourceResponse? =
        when (scheme) {
            CID_SCHEME -> serveCid(url)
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
