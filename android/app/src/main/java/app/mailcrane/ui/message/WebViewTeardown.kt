package app.mailcrane.ui.message

import android.os.Handler
import android.os.Looper
import android.view.Choreographer
import android.view.ViewGroup
import android.webkit.WebView
import java.util.Collections
import java.util.WeakHashMap

// Both main thread only: the web view's client is called there, and Compose releases views there.

/** Views [releaseWebView] took: each is torn down once, and a renderer that dies meanwhile is nobody's news. */
private val released: MutableSet<WebView> = Collections.newSetFromMap(WeakHashMap())

/** Views whose renderer died (#1802): unusable, so only removed and destroyed, never paused or stopped first. */
private val rendererGone: MutableSet<WebView> = Collections.newSetFromMap(WeakHashMap())

private val mainHandler by lazy { Handler(Looper.getMainLooper()) }

/** [view]'s renderer died: [releaseWebView] makes no more calls on it than it must. */
internal fun noteRendererGone(view: WebView) {
    rendererGone += view
}

/** True once [view] was released: whatever it reports now (a dead renderer) is for no one. */
internal fun isReleased(view: WebView): Boolean = view in released

/**
 * Tears down a message web view the composition dropped (#2253): a card scrolled out of the conversation, the screen
 * left, or a dead renderer's view (#1802). Destroying it at once, still attached, crashed the RenderThread: a display
 * list it was in (an animated row's layer) could be drawn again after the destroy, its draw functor gone
 * (`GLFunctorDrawable::onDraw`, SIGSEGV). So, as `WebView.destroy()` asks, it's stopped and taken out of the view
 * hierarchy first, and destroyed only [later]: by default after the next frame, whose draw no longer holds it (its
 * callback starts that frame; the post runs once the frame is drawn and handed to the RenderThread). A frame, not
 * only the next message: a view released outside a frame (the activity going, a state change) would otherwise be
 * destroyed before any draw without it (#2253 self-review). Not `view.post`: a detached view runs that only when
 * attached again, so never.
 *
 * A second call for the same view does nothing: it's destroyed once.
 */
internal fun releaseWebView(
    view: WebView,
    later: (Runnable) -> Unit = ::afterNextFrame,
) {
    if (!released.add(view)) return
    if (view !in rendererGone) {
        view.stopLoading()
        view.onPause()
    }
    (view.parent as? ViewGroup)?.removeView(view)
    later(Runnable { view.destroy() })
}

/** Runs [task] on the main thread once the next frame has been drawn. Main thread only. */
private fun afterNextFrame(task: Runnable) {
    Choreographer.getInstance().postFrameCallback { mainHandler.post(task) }
}
