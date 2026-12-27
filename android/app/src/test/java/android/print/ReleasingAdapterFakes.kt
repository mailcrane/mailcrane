package android.print

import android.os.CancellationSignal
import android.os.ParcelFileDescriptor

/**
 * The print framework's result callbacks have package-private constructors, so a test double has to sit in this
 * package (#2904). They record which result the adapter gave.
 */
class RecordingLayoutCallback : PrintDocumentAdapter.LayoutResultCallback() {
    var failed = 0
    var finished = 0

    override fun onLayoutFailed(error: CharSequence?) {
        failed++
    }

    override fun onLayoutFinished(
        info: PrintDocumentInfo?,
        changed: Boolean,
    ) {
        finished++
    }
}

class RecordingWriteCallback : PrintDocumentAdapter.WriteResultCallback() {
    var failed = 0
    var finished = 0

    override fun onWriteFailed(error: CharSequence?) {
        failed++
    }

    override fun onWriteFinished(pages: Array<out PageRange>?) {
        finished++
    }
}

/** An adapter that counts the calls that reach it. */
class CountingAdapter : PrintDocumentAdapter() {
    var layouts = 0
    var writes = 0
    var finishes = 0

    override fun onLayout(
        oldAttributes: PrintAttributes?,
        newAttributes: PrintAttributes,
        cancellationSignal: CancellationSignal?,
        callback: LayoutResultCallback,
        extras: android.os.Bundle?,
    ) {
        layouts++
        callback.onLayoutFinished(null, true)
    }

    override fun onWrite(
        pages: Array<out PageRange>,
        destination: ParcelFileDescriptor,
        cancellationSignal: CancellationSignal?,
        callback: WriteResultCallback,
    ) {
        writes++
        callback.onWriteFinished(pages)
    }

    override fun onFinish() {
        finishes++
    }
}
