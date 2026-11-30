package app.mailcrane.debug

/**
 * Developer tools that exist only in debug builds (#289). The debug source set binds the real
 * tools; release builds bind [NoDebugTools], so release code has nothing to call.
 */
interface DebugTools {
    /** Whether this build has debug tools; `false` in release builds. */
    val available: Boolean

    /**
     * Replaces the inbox of the local-only Fixtures account (`fixtures@example.org`) with the test
     * messages from `tests/fixtures`, creating the account the first time. That account never
     * connects to a server. Returns how many messages its inbox now holds; throws on failure.
     */
    suspend fun loadFixtures(): Int

    /**
     * "Forget downloaded bodies" (#1054), for QA: every message of a real account goes back to "not
     * downloaded" and its stored body is dropped, so the next open fetches it from the server again.
     * The Fixtures account keeps its own. Returns how many were forgotten; throws on failure. Does
     * nothing where there are no debug tools.
     */
    suspend fun forgetBodies(): Int = 0

    /**
     * How long compose holds back loading a saved draft or a reply's quote (#453), so QA can see and screenshot the
     * locked form and hear its TalkBack announcement, which a local load is otherwise too fast to show. 0 where
     * there are no debug tools: release builds never wait.
     */
    val composeLoadHoldMs: Long get() = 0

    /** Turns that hold on or off (#453). Does nothing where there are no debug tools. */
    fun setComposeLoadHold(on: Boolean) {}
}

/**
 * How long the compose load hold lasts when it's on (#453): long enough to look and to hear TalkBack, short of the
 * 30 s load timeout. The debug tools hold for it, and the switch's description shows it.
 */
const val COMPOSE_LOAD_HOLD_MS = 5_000L

/** Release builds: no debug tools. */
object NoDebugTools : DebugTools {
    override val available: Boolean = false

    override suspend fun loadFixtures(): Int = 0
}
