package app.mailcrane.ui.message

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.print.PageRange
import android.print.PrintAttributes
import android.print.PrintDocumentAdapter
import android.print.PrintManager
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.LifecycleOwner
import app.mailcrane.core.InlinePart

/** The longest print job name, in characters (#1407): the print dialog and the spooler show it on one line. */
internal const val PRINT_JOB_NAME_MAX = 60

/** The print job's name (#1407): the [subject], cut to [PRINT_JOB_NAME_MAX] characters, or [untitled] when empty. */
internal fun printJobName(
    subject: String,
    untitled: String,
): String {
    val name = subject.trim()
    if (name.isEmpty()) return untitled
    if (name.codePointCount(0, name.length) <= PRINT_JOB_NAME_MAX) return name
    // By code points, so an emoji isn't cut in half.
    return name.substring(0, name.offsetByCodePoints(0, PRINT_JOB_NAME_MAX))
}

/**
 * The share sheet for a message (#1407): plain text, with [subject] as the subject unless it's empty, in the system
 * chooser titled [chooserTitle]. The text and subject are the core's, already cleaned and cut.
 */
internal fun shareIntent(
    subject: String,
    text: String,
    chooserTitle: String,
): Intent {
    val send =
        Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(Intent.EXTRA_TEXT, text)
            if (subject.isNotEmpty()) putExtra(Intent.EXTRA_SUBJECT, subject)
        }
    return Intent.createChooser(send, chooserTitle)
}

/**
 * Opens the share sheet for a message (#1407). Nothing happens if no app can take it, or if the system refuses it
 * (a `TransactionTooLargeException` arrives wrapped in a `RuntimeException`). Returns whether the sheet was asked for.
 */
internal fun shareMessage(
    context: Context,
    subject: String,
    text: String,
    chooserTitle: String,
): Boolean {
    val intent = shareIntent(subject, text, chooserTitle)
    val activity = context.findActivity()
    if (activity == null) intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    return try {
        (activity ?: context).startActivity(intent)
        true
    } catch (_: ActivityNotFoundException) {
        // No app takes text; nothing to do.
        false
    } catch (_: RuntimeException) {
        // The system refused the intent: nothing was shared, and the reader stays open.
        false
    }
}

/** The activity under [this] context, through any theme or locale wrapper (#1407 review); null when there is none. */
private tailrec fun Context.findActivity(): Activity? =
    when (this) {
        is Activity -> this
        is ContextWrapper -> baseContext.findActivity()
        else -> null
    }

/** How long a print's page may load before the print is dropped (#1833 review). */
internal const val PRINT_LOAD_DEADLINE_MS = 30_000L

/** The web views a print is loading or printing from, kept until their job ends (main thread only). */
private val printing = mutableSetOf<WebView>()

/**
 * Prints [document], the core's print document (#1407), as job [jobName]. It loads in an off-screen web view locked
 * down like the reader's (remote content only when [allowRemote], `cid:` images from [inlinePart], no links), on a
 * white page whatever the theme; once loaded, [startJob] hands it to the system's print dialog. [context] is the
 * activity, or a context wrapping it: the print dialog needs the activity itself, so the web view is made with that
 * (#1407 review). The web view is kept until the job ends; a rotation recreates the activity,
 * and a print still loading then is dropped with it (#1407 review: else the web view, and the activity it holds,
 * would stay in [printing] for good). The dialog opens only if [stillWanted] says so once the page has loaded (#1407
 * review: not over another screen once the reader was left). [onNotStarted] runs if the print dialog wasn't asked
 * for, whatever the reason (#1407 QA: Print then takes a tap again). [onTimedOut] runs after it when the page's
 * load took longer than [PRINT_LOAD_DEADLINE_MS] with the screen started, so the drop is not silent (#2908); a drop
 * for any other reason does not call it. That time counts only while the activity is started: Home stops the clock,
 * and the screen coming back starts it again in full. [onStarted] runs once [startJob] has returned
 * (#1833). [startJob] returns what tells the job its renderer is gone, if there is one. From then on a dead
 * renderer calls it, once (#2904: Android says a web view whose renderer is gone is not to be used again, and the print adapter would go on
 * calling it, for a paper-size change say); the adapter then fails the layout and write it is asked for, and its
 * `onFinish` releases the view, as when the job ends. The job isn't cancelled: that would drop a document the user
 * confirmed and that may be written already.
 * The guard is freed only when the job ends, never under a print dialog that is still up. Returns the web view, for
 * tests.
 */
internal fun printMessage(
    context: Context,
    document: String,
    jobName: String,
    allowRemote: Boolean,
    inlinePart: (contentId: String) -> InlinePart?,
    onNotStarted: () -> Unit = {},
    onTimedOut: () -> Unit = {},
    onStarted: () -> Unit = {},
    stillWanted: () -> Boolean = { true },
    startJob: (WebView, String) -> (() -> Unit)? = ::startPrintJob,
): WebView {
    val activity = context.findActivity()
    val view = WebView(activity ?: context)
    lockDown(view, allowRemote)
    // Printed on paper: never darkened.
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) view.settings.isAlgorithmicDarkeningAllowed = false
    view.setBackgroundColor(Color.WHITE)
    val owner = activity as? LifecycleOwner
    var started = false
    var rendererGone: (() -> Unit)? = null
    // True from the load to the page's end, or the renderer's (#1833 review).
    var loading = true
    val handler = Handler(Looper.getMainLooper())
    var dropIfLoading: LifecycleEventObserver? = null
    val deadline =
        Runnable {
            // A page that never finishes (an image server holding the connection open): stop it, so Print and Share
            // take a tap again instead of staying held for the whole visit.
            if (loading && view in printing) {
                loading = false
                dropIfLoading?.let { owner?.lifecycle?.removeObserver(it) }
                view.stopLoading()
                release(view)
                onNotStarted()
                // Not over another screen, if the reader was left meanwhile.
                if (stillWanted()) onTimedOut()
            }
        }

    // One deadline at a time: arming again restarts it.
    fun arm() {
        handler.removeCallbacks(deadline)
        handler.postDelayed(deadline, PRINT_LOAD_DEADLINE_MS)
    }

    val observer =
        LifecycleEventObserver { _, event ->
            if (!loading || view !in printing) return@LifecycleEventObserver
            when (event) {
                // Time in the background is not the page's: stop the clock, and give the full time again on return.
                Lifecycle.Event.ON_STOP -> handler.removeCallbacks(deadline)
                Lifecycle.Event.ON_START -> arm()
                Lifecycle.Event.ON_DESTROY -> {
                    loading = false
                    handler.removeCallbacks(deadline)
                    release(view)
                    onNotStarted()
                }
                else -> {}
            }
        }
    dropIfLoading = observer
    view.webViewClient =
        PrintWebViewClient(
            inlinePart,
            onGone = { gone ->
                // The renderer died (killed for memory, or crashed on the page): nothing to print from.
                owner?.lifecycle?.removeObserver(observer)
                loading = false
                handler.removeCallbacks(deadline)
                if (!started && gone in printing) {
                    release(gone)
                    onNotStarted()
                } else if (started && gone in printing) {
                    // The job is not cancelled (PrintJob.cancel acts only on a job the user already confirmed, whose
                    // document may be written): its adapter fails what it is still asked for. The view is released
                    // when the job ends.
                    try {
                        val tell = rendererGone
                        rendererGone = null
                        tell?.invoke()
                    } catch (_: RuntimeException) {
                    }
                }
            },
        ) { loaded ->
            owner?.lifecycle?.removeObserver(observer)
            loading = false
            handler.removeCallbacks(deadline)
            // Released already: the activity went while the page loaded.
            if (loaded !in printing) return@PrintWebViewClient
            // Not while the screen is in the background: the deadline is stopped there (#2908), so a page that
            // finishes late must not open a print dialog long after the person gave up.
            val hidden = owner != null && !owner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
            if (hidden || !stillWanted()) {
                release(loaded)
                onNotStarted()
                return@PrintWebViewClient
            }
            try {
                rendererGone = startJob(loaded, jobName)
            } catch (_: RuntimeException) {
                // The activity went (a rotation) or printing isn't available: nothing to print with.
                release(loaded)
                onNotStarted()
                return@PrintWebViewClient
            }
            // Outside the try: a failing callback must not tear down a job that is already running.
            started = true
            onStarted()
        }.also { it.allowRemote = allowRemote }
    printing += view
    owner?.lifecycle?.addObserver(observer)
    // A stopped activity's clock starts at its ON_START (the observer arms it); otherwise now.
    if (owner == null || owner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) arm()
    // No base URL: the page has an opaque origin and nothing to resolve relative URLs against.
    view.loadDataWithBaseURL(null, document, "text/html", "utf-8", null)
    return view
}

/**
 * Hands the loaded [view] to the system's print dialog as job [jobName]; the view goes when the job ends. Throws when
 * there's nothing to print with (no print service, or the activity went).
 */
internal fun startPrintJob(
    view: WebView,
    jobName: String,
): () -> Unit {
    val manager = checkNotNull(view.context.getSystemService(PrintManager::class.java)) { "no print service" }
    check(view.context.findActivity()?.isDestroyed != true) { "the activity went" }
    // Null without a print service (FEATURE_PRINTING missing, or the spooler off): nothing opened.
    val adapter = ReleasingAdapter(view.createPrintDocumentAdapter(jobName)) { release(view) }
    checkNotNull(manager.print(jobName, adapter, null)) { "printing isn't available" }
    // Not cancelled: PrintJob.cancel does nothing for a job still in the preview dialog and, for one the user
    // confirmed, would drop a document that may be written already. The adapter fails what it's still asked for.
    return { adapter.rendererGone = true }
}

private fun release(view: WebView) {
    if (printing.remove(view)) view.destroy()
}

/**
 * Calls [onLoaded] once, when the page has loaded, or [onGone] if its renderer dies first or later; otherwise the
 * reader's client, links ignored. Its own [onRenderProcessGone] handles a dead renderer, so the reader's callback is
 * never called.
 */
private class PrintWebViewClient(
    inlinePart: (contentId: String) -> InlinePart?,
    private val onGone: (WebView) -> Unit,
    private val onLoaded: (WebView) -> Unit,
) : SafeWebViewClient(inlinePart, onOpenLink = {}, onRenderGone = { _, _ -> }) {
    private var loaded = false

    /** The view is unusable now; handled, so the app isn't taken down with it (the default). */
    override fun onRenderProcessGone(
        view: WebView,
        detail: RenderProcessGoneDetail?,
    ): Boolean {
        loaded = true
        onGone(view)
        return true
    }

    override fun onPageFinished(
        view: WebView,
        url: String?,
    ) {
        if (loaded) return
        loaded = true
        onLoaded(view)
    }
}

/** The web view's print adapter, calling [onDone] once the job has finished (printed, saved or cancelled). */
internal class ReleasingAdapter(
    private val delegate: PrintDocumentAdapter,
    private val onDone: () -> Unit,
) : PrintDocumentAdapter() {
    /** True once the web view's renderer is gone: the view is not used again, so layout and write fail (#2904). */
    @Volatile
    var rendererGone = false

    override fun onStart() = delegate.onStart()

    override fun onLayout(
        oldAttributes: PrintAttributes?,
        newAttributes: PrintAttributes,
        cancellationSignal: CancellationSignal?,
        callback: PrintDocumentAdapter.LayoutResultCallback,
        extras: Bundle?,
    ) {
        if (rendererGone) {
            if (cancellationSignal?.isCanceled == true) {
                callback.onLayoutCancelled()
            } else {
                callback.onLayoutFailed("renderer gone")
            }
        } else {
            delegate.onLayout(oldAttributes, newAttributes, cancellationSignal, callback, extras)
        }
    }

    override fun onWrite(
        pages: Array<out PageRange>,
        destination: ParcelFileDescriptor,
        cancellationSignal: CancellationSignal?,
        callback: PrintDocumentAdapter.WriteResultCallback,
    ) {
        if (rendererGone) {
            if (cancellationSignal?.isCanceled == true) {
                callback.onWriteCancelled()
            } else {
                callback.onWriteFailed("renderer gone")
            }
        } else {
            delegate.onWrite(pages, destination, cancellationSignal, callback)
        }
    }

    override fun onFinish() {
        try {
            // A dead renderer's adapter is not called again; a failure of the call must not keep the view either.
            if (!rendererGone) delegate.onFinish()
        } finally {
            onDone()
        }
    }
}
