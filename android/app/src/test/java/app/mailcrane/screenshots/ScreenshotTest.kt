package app.mailcrane.screenshots

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.AttachmentInfo
import app.mailcrane.core.BlockCandidate
import app.mailcrane.core.BlockedSenderInfo
import app.mailcrane.core.BlockedSenderKind
import app.mailcrane.core.ConnectionSecurity
import app.mailcrane.core.DiscoveredJmapSettings
import app.mailcrane.core.DiscoveredSettings
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.JmapSettingsSource
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.ReceiptPolicy
import app.mailcrane.core.ReceiptRequest
import app.mailcrane.core.RuleActionInfo
import app.mailcrane.core.RuleConditionInfo
import app.mailcrane.core.RuleInfo
import app.mailcrane.core.RuleInput
import app.mailcrane.core.SaveSentSetting
import app.mailcrane.core.ServerConfig
import app.mailcrane.core.SettingsSource
import app.mailcrane.core.ThreadSummary
import app.mailcrane.settings.AccountColorContent
import app.mailcrane.settings.AccountColorState
import app.mailcrane.settings.AccountsSection
import app.mailcrane.settings.BlockedSendersAccount
import app.mailcrane.settings.BlockedSendersContent
import app.mailcrane.settings.BlockedSendersSection
import app.mailcrane.settings.BlockedSendersState
import app.mailcrane.settings.DisplayNameRowContent
import app.mailcrane.settings.LocalSwipePreviewNow
import app.mailcrane.settings.ReadReceiptsContent
import app.mailcrane.settings.RulesList
import app.mailcrane.settings.RulesState
import app.mailcrane.settings.SaveSentContent
import app.mailcrane.settings.SettingsContent
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.SignatureContent
import app.mailcrane.settings.SignatureRowContent
import app.mailcrane.settings.SignatureState
import app.mailcrane.settings.groups.GroupSections
import app.mailcrane.settings.groups.GroupSettings
import app.mailcrane.settings.groups.SettingsGroupScreen
import app.mailcrane.ui.account.ConfirmStepContent
import app.mailcrane.ui.account.ManualSetupActions
import app.mailcrane.ui.account.ManualSetupUiState
import app.mailcrane.ui.account.SetupStep
import app.mailcrane.ui.brand.CraneMark
import app.mailcrane.ui.compose.ComposeActions
import app.mailcrane.ui.compose.ComposeContent
import app.mailcrane.ui.compose.ComposeUiState
import app.mailcrane.ui.compose.RecipientChip
import app.mailcrane.ui.compose.RecipientFieldState
import app.mailcrane.ui.message.MessageContent
import app.mailcrane.ui.message.MessageState
import app.mailcrane.ui.message.ReadReceiptBanner
import app.mailcrane.ui.message.ReceiptAnswering
import app.mailcrane.ui.messagelist.BlockSenderSheetContent
import app.mailcrane.ui.messagelist.MessageListContent
import app.mailcrane.ui.messagelist.MessageListState
import app.mailcrane.ui.theme.MailcraneTheme
import com.github.takahirom.roborazzi.captureRoboImage
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.time.Instant
import java.time.ZoneOffset
import java.time.ZonedDateTime
import java.util.Locale
import java.util.TimeZone

/**
 * Screenshot tests of the main screens (#605), in light, dark and at the largest font scale (200 %), so a UI
 * change shows up as an image diff in CI instead of a manual screenshot pass. Synthetic data only.
 *
 * The goldens live in `src/test/screenshots/`. `./gradlew verifyRoborazziDebug` (run by `cargo xtask ci`)
 * fails on a diff and leaves the comparison images in `build/outputs/roborazzi/`; after an intended change,
 * `./gradlew recordRoborazziDebug` records them again (under `locks/heavy-job`).
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB-w411dp-h891dp-mdpi")
class ScreenshotTest {
    @Before
    fun fixedClockAndPlace() {
        // Dates render the same on every machine.
        TimeZone.setDefault(TimeZone.getTimeZone("UTC"))
        Locale.setDefault(Locale.UK)
    }

    /** Captures [content] in light, dark and at 200 % text, as `<name>_light.png` and so on. */
    private fun capture(
        name: String,
        content: @Composable () -> Unit,
    ) {
        for ((variant, dark, fontScale) in VARIANTS) {
            captureRoboImage("src/test/screenshots/${name}_$variant.png") {
                val base = LocalDensity.current
                CompositionLocalProvider(LocalDensity provides Density(base.density, fontScale)) {
                    MailcraneTheme(darkTheme = dark) { Surface { content() } }
                }
            }
        }
    }

    @Test
    fun messageList() =
        capture("message_list") {
            MessageListContent(
                state =
                    MessageListState(
                        messages = (1L..6L).map(::message),
                        isLoading = false,
                        grouped = true,
                        threads = threads,
                    ),
                title = "Inbox",
                snackbar = SnackbarHostState(),
                onRefresh = {},
                onLoadMore = {},
                onOpenFolders = {},
                onCompose = {},
                onOpenSearch = {},
            )
        }

    @Test
    fun message() =
        capture("message") {
            MessageContent(
                state = MessageState.Ready(detail, remoteAllowed = false),
                onBack = {},
                onRetry = {},
                onLoadRemoteImages = {},
                inlinePart = { null },
                onOpenLink = {},
                folders = folders,
            )
        }

    /** #2572: the read receipt card, with an address long enough to be cut. */
    @Test
    fun readReceipt() =
        capture("read_receipt") {
            ReadReceiptBanner(
                ReceiptRequest(sendTo = "read-receipts-for-the-planning-group@departments.example.org"),
                ReceiptAnswering(waiting = false, onSend = {}, onDecline = {}),
            )
        }

    @Test
    fun compose() =
        capture("compose") {
            ComposeContent(
                ComposeUiState(accounts = listOf(AccountSummary(1, "ann@example.org", "Ann")), fromAccountId = 1),
                ComposeActions(),
            )
        }

    /** #1450: the list beside the open message (here message 2), as the list pane of a tablet shows it. */
    @Test
    fun messageListCurrent() =
        capture("message_list_current") {
            MessageListContent(
                state = MessageListState(messages = (1L..6L).map(::message), isLoading = false),
                title = "Inbox",
                snackbar = SnackbarHostState(),
                onRefresh = {},
                onLoadMore = {},
                onCompose = {},
                onOpenSearch = {},
                openMessageIds = setOf(2),
            )
        }

    /** #1451: compose on a wide screen keeps to a readable width, centred. */
    @Test
    @Config(qualifiers = "en-rGB-w1280dp-h800dp-mdpi")
    fun composeWide() =
        capture("compose_wide") {
            ComposeContent(
                ComposeUiState(
                    accounts = listOf(AccountSummary(1, "ann@example.org", "Ann")),
                    fromAccountId = 1,
                    to =
                        RecipientFieldState(
                            chips = listOf(RecipientChip("Bob <bob@example.net>", "Bob", "bob@example.net", null)),
                        ),
                    subject = "Plans for the week",
                    body = "Hello Bob,\n\nSee you at lunch on Thursday.\n\nAnn",
                ),
                ComposeActions(),
            )
        }

    @Test
    fun settings() =
        capture("settings") {
            SettingsContent(onBack = {}) { AccountsSection(SCREENSHOT_ACCOUNTS, onAdd = {}) }
        }

    /** #1283: on a tablet the list keeps a readable width, centred. */
    @Test
    @Config(qualifiers = "en-rGB-w840dp-h1200dp-mdpi")
    fun settingsTablet() =
        capture("settings_tablet") {
            SettingsContent(onBack = {}) { AccountsSection(SCREENSHOT_ACCOUNTS, onAdd = {}) }
        }

    @Test
    fun setupGoogleWorkspace() =
        capture("setup_google_workspace") {
            ConfirmStepContent(
                ManualSetupUiState(
                    email = "ana@example.org",
                    step = SetupStep.CONFIRM,
                    googleSignIn = true,
                    found =
                        DiscoveredSettings(
                            source = SettingsSource.ISPDB,
                            sourceDomain = "google.com",
                            providerName = null,
                            imap = ServerConfig("imap.gmail.com", 993u, ConnectionSecurity.TLS),
                            smtp = ServerConfig("smtp.gmail.com", 465u, ConnectionSecurity.TLS),
                            username = "ana@example.org",
                            handledByGoogle = true,
                        ),
                ),
                ManualSetupActions(),
            )
        }

    /** JMAP found next to IMAP (#1652): JMAP first and chosen, IMAP selectable beneath. */
    @Test
    fun setupJmapFound() =
        capture("setup_jmap_found") {
            ConfirmStepContent(
                ManualSetupUiState(
                    email = "ana@example.org",
                    step = SetupStep.CONFIRM,
                    jmap = true,
                    jmapServer = "https://example.org/jmap/session",
                    foundJmap =
                        DiscoveredJmapSettings(
                            sessionUrl = "https://example.org/jmap/session",
                            host = "example.org",
                            source = JmapSettingsSource.WELL_KNOWN,
                        ),
                    found =
                        DiscoveredSettings(
                            source = SettingsSource.AUTOCONFIG,
                            sourceDomain = "example.org",
                            providerName = "Example Mail",
                            imap = ServerConfig("imap.example.org", 993u, ConnectionSecurity.TLS),
                            smtp = ServerConfig("smtp.example.org", 465u, ConnectionSecurity.TLS),
                            username = "ana@example.org",
                        ),
                ),
                ManualSetupActions(),
            )
        }

    /** #3025: Block sender for one message, with two accounts. */
    @Test
    fun blockSender() = capture("block_sender") { BlockSenderSheetContent(blockCandidates.take(1), blockAccounts) {} }

    /** #3025: Block sender for a selection from several senders. */
    @Test
    fun blockSenders() = capture("block_senders") { BlockSenderSheetContent(blockCandidates, blockAccounts) {} }

    /** #3025: the Blocked senders page with two accounts. */
    @Test
    fun blockedSenders() =
        capture("blocked_senders") {
            val address = BlockedSenderKind.ADDRESS
            val work = "newsletter-and-offers@departments.example.net"
            BlockedSendersContent(
                BlockedSendersState(
                    loaded = true,
                    sections =
                        listOf(
                            BlockedSendersSection(
                                BlockedSendersAccount(1, "ann@example.org", 1),
                                listOf(
                                    BlockedSenderInfo(BlockedSenderKind.DOMAIN, "shop.example", "shop.example", 2),
                                    BlockedSenderInfo(address, "bob@example.com", "bob@example.com", 1),
                                ),
                            ),
                            BlockedSendersSection(
                                BlockedSendersAccount(2, "ann@example.net", 3),
                                listOf(BlockedSenderInfo(address, work, work, 1)),
                            ),
                        ),
                ),
                onBack = {},
                onUnblock = { _, _ -> },
                onUndo = {},
                onUndoOver = {},
            )
        }

    private val blockAccounts = mapOf(1L to "ann@example.org", 2L to "ann@example.net")

    private val blockCandidates =
        listOf(
            BlockCandidate(1, "bob@shop.example", "bob@shop.example", "shop.example", "shop.example", listOf(1L)),
            BlockCandidate(1, "eve@example.com", "eve@example.com", null, null, listOf(2L)),
            BlockCandidate(
                2,
                "offers@xn--bcher-kva.example",
                "offers@bücher.example",
                "xn--bcher-kva.example",
                "bücher.example",
                listOf(3L),
            ),
        )

    @Test
    fun settingsAppearance() =
        capture("settings_appearance") {
            SettingsGroupScreen(SettingsScreenId.Appearance, GroupSettings(), GroupSections(), onBack = {})
        }

    /** General's four sections (#1282), the swipe sample at a fixed time. */
    @Test
    fun settingsGeneral() =
        capture("settings_general") {
            val sampleTime = ZonedDateTime.ofInstant(Instant.ofEpochSecond(DAY), ZoneOffset.UTC)
            CompositionLocalProvider(LocalSwipePreviewNow provides sampleTime) {
                SettingsGroupScreen(SettingsScreenId.General, GroupSettings(), GroupSections(), onBack = {})
            }
        }

    /** Notifications with two accounts, each with its own sound and vibration row (#1503). */
    @Test
    fun settingsNotifications() =
        capture("settings_notifications") {
            val accounts =
                listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "ann@example.net", "Ann (work)"))
            SettingsGroupScreen(
                SettingsScreenId.Notifications,
                GroupSettings(),
                GroupSections(accounts = accounts),
                onBack = {},
            )
        }

    @Test
    fun accountSettings() =
        capture("account_settings") {
            // #1284: the page's rows as they come, with Your name and Signature opening their own screens.
            Column(Modifier.verticalScroll(rememberScrollState())) {
                DisplayNameRowContent(name = "Ann", onClick = {})
                SignatureRowContent(enabled = true, onOpen = {})
                SaveSentContent(current = SaveSentSetting.AUTOMATIC, onChange = {})
                ReadReceiptsContent(current = ReceiptPolicy.ASK, onChange = {})
                AccountColorContent(state = AccountColorState(chosen = null, automatic = 3), onChange = {})
            }
        }

    /** #1284: the signature on its own screen. */
    @Test
    fun accountSignature() =
        capture("account_signature") {
            SignatureContent(
                state = SignatureState(loaded = true, text = "Ann\nexample.org"),
                onTextChange = {},
                onEnabledChange = {},
                onSave = {},
            )
        }

    /**
     * The About logo's fold (#1060): its first frame (the flat sheet) and its last (the crane, which is the logo),
     * light and dark. Drawn from the facets design/crane_fold.py writes.
     */
    @Test
    fun craneFold() {
        for ((frame, progress) in listOf("flat" to 0f, "crane" to 1f)) {
            for ((variant, dark) in listOf("light" to false, "dark" to true)) {
                captureRoboImage("src/test/screenshots/crane_fold_${frame}_$variant.png") {
                    MailcraneTheme(darkTheme = dark) {
                        Surface { CraneMark(Modifier.size(width = 120.dp, height = 91.dp), progress = progress) }
                    }
                }
            }
        }
    }

    @Test
    fun rules() =
        capture("rules") {
            RulesList(
                state =
                    RulesState(
                        rules = listOf(rule(1, "Receipts to a folder"), rule(2, "Flag the boss")),
                        loading = false,
                    ),
                snackbar = SnackbarHostState(),
                onBack = {},
                onAdd = {},
                onOpen = {},
                onEnabled = { _, _ -> },
                onMove = { _, _ -> },
            )
        }

    private fun message(id: Long) =
        MessageSummary(
            priority = Priority.NORMAL,
            id = id,
            fromName = "Sender $id",
            fromAddr = "sender$id@example.org",
            subject = "Subject of message $id",
            snippet = "The first words of the message, which may run on for a while",
            date = DAY - id * 86_400,
            isSeen = id % 2 == 0L,
            isFlagged = id == 1L,
            hasAttachments = id == 2L,
        )

    private val threads =
        listOf(
            ThreadSummary(
                threadId = 10,
                subject = "Re: Release plans",
                participants = listOf("Dana Example", "Erik Example", "Test"),
                messageCount = 4u,
                unreadCount = 1u,
                lastDate = DAY,
                hasAttachments = false,
                isFlagged = false,
                newestMessageId = 1,
            ),
            ThreadSummary(
                threadId = 11,
                subject = "Re: Lunch on Friday?",
                participants = listOf("Carol Example", "Ann Example"),
                messageCount = 2u,
                unreadCount = 0u,
                lastDate = DAY - 86_400,
                hasAttachments = false,
                isFlagged = true,
                newestMessageId = 2,
            ),
        )

    private val detail =
        MessageDetail(
            priority = Priority.NORMAL,
            id = 1,
            folderId = 7,
            from = MessageAddress("Ana Example", "ana@example.org"),
            to = listOf(MessageAddress("Bob", "bob@example.com")),
            cc = emptyList(),
            date = DAY,
            subject = "Plans for the week",
            isSeen = true,
            isFlagged = false,
            body = MessageBody.Plain("Hello Bob,\n\nSee you at lunch on Thursday.\n\nAna"),
            attachments = listOf(AttachmentInfo("agenda.pdf", "application/pdf", 20_000u, "2")),
        )

    private val folders =
        listOf(
            FolderSummary(1, "INBOX", FolderRole.INBOX, 0u, 3u),
            FolderSummary(2, "Sent", FolderRole.SENT, 0u, 0u),
            FolderSummary(3, "Projects", null, 0u, 0u, canChange = true),
        )

    private fun rule(
        id: Long,
        name: String,
    ) = RuleInfo(
        id = id,
        rule =
            RuleInput(
                accountId = 1,
                name = name,
                enabled = id == 1L,
                matchAll = true,
                stopProcessing = false,
                conditions = listOf(RuleConditionInfo.Subject("receipt")),
                actions = listOf(RuleActionInfo.Flag),
            ),
        missingFolder = null,
    )

    private companion object {
        /** A fixed day in the past (Wednesday 15 January 2025, 10:00 UTC): no "today" or clock in the images. */
        const val DAY = 1_736_935_200L

        /** Name, dark theme, font scale. */
        val VARIANTS = listOf(Triple("light", false, 1f), Triple("dark", true, 1f), Triple("large", false, 2f))

        /** The accounts the settings goldens list (#1283). */
        val SCREENSHOT_ACCOUNTS =
            listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "ann@example.net", "Ann (work)"))
    }
}
