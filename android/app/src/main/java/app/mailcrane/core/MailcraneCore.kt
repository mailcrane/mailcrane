package app.mailcrane.core

/** What the apps can ask the Rust core. An interface so view models can be tested with a fake. */
interface MailcraneCore {
    fun hello(): String

    /** The usual port for [protocol] with [security]: IMAP 993/143, SMTP 465/587. */
    fun defaultPort(
        protocol: MailServer,
        security: ConnectionSecurity,
    ): Int

    /**
     * Validates [config], logs in to both servers and only then saves the account, with the
     * password in secure storage. Returns the new account's id.
     *
     * @throws AddAccountException when anything fails; nothing is saved in that case.
     * @throws SetupRefusedException instead when the IMAP server also sent its own words (`[ALERT]`, #885):
     *   it wraps the [AddAccountException] as `error`, with the sanitised `serverMessage` beside it.
     */
    suspend fun addAccountManual(
        config: ManualAccountConfig,
        password: String,
    ): Long

    /**
     * Looks for server settings for [email] (M1-15), most trusted first, within 20 seconds. The
     * address is never sent anywhere.
     *
     * @throws DiscoverException when nothing was found; the app then offers manual setup.
     */
    suspend fun discoverSettings(email: String): List<DiscoveredSettings> = throw DiscoverException.NotFound()

    /**
     * Looks for a JMAP server for [email]'s domain (#1652): its `/.well-known/jmap`, asked without
     * credentials, and its `_jmap._tcp` SRV record, within 20 seconds. Null when there is none. Setup runs it next to
     * [discoverSettings] and offers JMAP first. The address is never sent anywhere.
     */
    suspend fun discoverJmap(email: String): DiscoveredJmapSettings? = null

    /** Whether [email] is a gmail.com or googlemail.com address, so setup offers Sign in with Google (M3-02). */
    fun isGmailAddress(email: String): Boolean = false

    /**
     * What is wrong with the sender [name], or null when a save would keep it (#1839): the core's check, the one
     * [addAccountGoogle] makes after the sign-in, asked before the browser opens.
     */
    fun checkSenderName(name: String): FieldProblem? = null

    /** Google's OAuth settings for [app.mailcrane.oauth.OAuthSignIn]. @throws OAuthFailure */
    fun googleOAuthProvider(): OAuthProviderConfig = throw OAuthFailure.InvalidProvider()

    /**
     * Adds a Google account after Sign in with Google (M3-02): [signInId] is what the redirect
     * returned. Logs in to Gmail with the token, then saves. @throws AddAccountException
     */
    suspend fun addAccountGoogle(
        signInId: String,
        email: String,
        displayName: String,
    ): Long = throw AddAccountException.NotReady()

    /**
     * Adds a JMAP account (M3-04): finds the session for [JmapAccountSetup.server] (a domain or the
     * session URL), logs in to check, then saves. Same errors as [addAccountManual].
     */
    suspend fun addAccountJmap(
        setup: JmapAccountSetup,
        password: String,
    ): Long = throw AddAccountException.NotReady()

    /**
     * The saved accounts, oldest first (M4-01). @throws SyncFailure when they can't be read: never an empty
     * list for a failure, which would look like no accounts at all (#792).
     */
    suspend fun listAccounts(): List<AccountSummary> = emptyList()

    /**
     * Signs account [accountId] in again after its provider stopped accepting it (#663): [signInId] is what
     * the redirect returned. The core checks the new token logs in to that account's own servers, then keeps it
     * for the same account (settings, signature, rules and mail stay). @throws AddAccountException
     */
    suspend fun signInAgain(
        signInId: String,
        accountId: Long,
    ): Unit = throw AddAccountException.NotReady()

    /**
     * Saves a new password for password account [accountId] once it logs in to the account's own servers, then
     * lets sync and sending log in again (#766). A refusal keeps the old password. @throws AddAccountException
     */
    suspend fun updatePassword(
        accountId: Long,
        password: String,
    ): Unit = throw AddAccountException.NotReady()
}

/**
 * Calls the core through the generated UniFFI bindings (the top-level functions in this package).
 * [dbPath] is the app's database file.
 */
class UniffiMailcraneCore(
    private val dbPath: String,
    private val dns: PlatformDns? = AndroidDns(),
) : MailcraneCore {
    override fun hello(): String = app.mailcrane.core.hello()

    override fun defaultPort(
        protocol: MailServer,
        security: ConnectionSecurity,
    ): Int =
        app.mailcrane.core
            .defaultPort(protocol, security)
            .toInt()

    override suspend fun addAccountManual(
        config: ManualAccountConfig,
        password: String,
    ): Long {
        val outcome = app.mailcrane.core.addAccountManualReporting(dbPath, config, password)
        outcome.accountId?.let { return it }
        val error = outcome.error ?: AddAccountException.SaveFailed()
        // The server's [ALERT] words, already cleaned by the core, go beside the error (#885).
        throw outcome.serverMessage?.let { SetupRefusedException(error, it) } ?: error
    }

    override suspend fun addAccountJmap(
        setup: JmapAccountSetup,
        password: String,
    ): Long = app.mailcrane.core.addAccountJmap(dbPath, setup, password)

    override suspend fun discoverSettings(email: String): List<DiscoveredSettings> =
        app.mailcrane.core.discoverSettings(email, dns)

    override suspend fun discoverJmap(email: String): DiscoveredJmapSettings? =
        app.mailcrane.core.discoverJmap(email, dns)

    override fun isGmailAddress(email: String): Boolean = app.mailcrane.core.isGmailAddress(email)

    override fun checkSenderName(name: String): FieldProblem? = app.mailcrane.core.checkSenderName(name)

    override fun googleOAuthProvider(): OAuthProviderConfig = app.mailcrane.core.googleOauthProvider()

    override suspend fun addAccountGoogle(
        signInId: String,
        email: String,
        displayName: String,
    ): Long = app.mailcrane.core.addAccountGoogle(dbPath, signInId, email, displayName)

    override suspend fun signInAgain(
        signInId: String,
        accountId: Long,
    ) = app.mailcrane.core.signInAgain(dbPath, signInId, accountId)

    override suspend fun updatePassword(
        accountId: Long,
        password: String,
    ) = app.mailcrane.core.updatePassword(dbPath, accountId, password)

    override suspend fun listAccounts(): List<AccountSummary> =
        kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
            app.mailcrane.core.listAccounts(dbPath)
        }
}

/**
 * A refused setup with the server's own words beside the error (#885): its `[ALERT]` text, sanitised by the
 * core. Show [serverMessage] as plain text, labelled as the server's; decide nothing on it.
 */
class SetupRefusedException(
    val error: AddAccountException,
    val serverMessage: String,
) : Exception(error)
