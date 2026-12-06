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
import android.os.ParcelFileDescriptor
import android.print.PageRange
import android.print.PrintAttributes
import android.print.PrintDocumentAdapter
import android.print.PrintManager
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
 * (a `TransactionTooLargeException` arrives wrapped in a `RuntimeException`).
 */
internal fun shareMessage(
    context: Context,
    subject: String,
    text: String,
    chooserTitle: String,
) {
    val intent = shareIntent(subject, text, chooserTitle)
    val activity = context.findActivity()
    if (activity == null) intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    try {
        (activity ?: context).startActivity(intent)
    } catch (_: ActivityNotFoundException) {
        // No app takes text; nothing to do.
    } catch (_: RuntimeException) {
        // The system refused the intent: nothing was shared, and the reader stays open.
    }
}

/** The activity under [this] context, through any theme or locale wrapper (#1407 review); null when there is none. */
private tailrec fun Context.findActivity(): Activity? =
    when (this) {
        is Activity -> this
        is ContextWrapper -> baseContext.findActivity()
        else -> null
    }

/** The web views a print is loading or printing from, kept until their job ends (main thread only). */
private val printing = mutableSetOf<WebView>()

/**
 * Prints [document], the core's print document (#1407), as job [jobName]. It loads in an off-screen web view locked
 * down like the reader's (remote content only when [allowRemote], `cid:` images from [inlinePart], no links), on a
 * white page whatever the theme; once loaded, [startJob] hands it to the system's print dialog. [context] is the
 * activity, or a context wrapping it: the print dialog needs the activity itself, so the web view is made with that
 * (#1407 review). The web view is kept until the job ends; a rotation recreates the activity,
 * and a print still loading then is dropped with it (#1407 review: else the web view, and the activity it holds,
 * would stay in [printing] for good). Returns the web view, for tests.
 */
internal fun printMessage(
    context: Context,
    document: String,
    jobName: String,
    allowRemote: Boolean,
    inlinePart: (contentId: String) -> InlinePart?,
    startJob: (WebView, String) -> Unit = ::startPrintJob,
): WebView {
    val activity = context.findActivity()
    val view = WebView(activity ?: context)
    lockDown(view, allowRemote)
    // Printed on paper: never darkened.
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) view.settings.isAlgorithmicDarkeningAllowed = false
    view.setBackgroundColor(Color.WHITE)
    val owner = activity as? LifecycleOwner
    val dropIfLoading =
        LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_DESTROY) release(view)
        }
    view.webViewClient =
        PrintWebViewClient(inlinePart) { loaded ->
            owner?.lifecycle?.removeObserver(dropIfLoading)
            // Released already: the activity went while the page loaded.
            if (loaded !in printing) return@PrintWebViewClient
            try {
                startJob(loaded, jobName)
            } catch (_: RuntimeException) {
                // The activity went (a rotation) or printing isn't available: nothing to print with.
                release(loaded)
            }
        }.also { it.allowRemote = allowRemote }
    printing += view
    owner?.lifecycle?.addObserver(dropIfLoading)
    // No base URL: the page has an opaque origin and nothing to resolve relative URLs against.
    view.loadDataWithBaseURL(null, document, "text/html", "utf-8", null)
    return view
}

/** Hands the loaded [view] to the system's print dialog as job [jobName]; the view goes when the job ends. */
internal fun startPrintJob(
    view: WebView,
    jobName: String,
) {
    val manager = view.context.getSystemService(PrintManager::class.java)
    if (manager == null || view.context.findActivity()?.isDestroyed == true) {
        release(view)
        return
    }
    manager.print(jobName, ReleasingAdapter(view.createPrintDocumentAdapter(jobName)) { release(view) }, null)
}

private fun release(view: WebView) {
    if (printing.remove(view)) view.destroy()
}

/** Calls [onLoaded] once, when the page has loaded; otherwise the reader's client, links ignored. */
private class PrintWebViewClient(
    inlinePart: (contentId: String) -> InlinePart?,
    private val onLoaded: (WebView) -> Unit,
) : SafeWebViewClient(inlinePart, onOpenLink = {}) {
    private var loaded = false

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
private class ReleasingAdapter(
    private val delegate: PrintDocumentAdapter,
    private val onDone: () -> Unit,
) : PrintDocumentAdapter() {
    override fun onStart() = delegate.onStart()

    override fun onLayout(
        oldAttributes: PrintAttributes?,
        newAttributes: PrintAttributes,
        cancellationSignal: CancellationSignal?,
        callback: PrintDocumentAdapter.LayoutResultCallback,
        extras: Bundle?,
    ) = delegate.onLayout(oldAttributes, newAttributes, cancellationSignal, callback, extras)

    override fun onWrite(
        pages: Array<out PageRange>,
        destination: ParcelFileDescriptor,
        cancellationSignal: CancellationSignal?,
        callback: PrintDocumentAdapter.WriteResultCallback,
    ) = delegate.onWrite(pages, destination, cancellationSignal, callback)

    override fun onFinish() {
        try {
            delegate.onFinish()
        } finally {
            onDone()
        }
    }
}
