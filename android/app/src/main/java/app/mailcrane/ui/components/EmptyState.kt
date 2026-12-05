package app.mailcrane.ui.components

import android.content.res.Configuration
import androidx.annotation.DrawableRes
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.ui.theme.MailcraneTheme

/**
 * A screen with nothing to show: a brand illustration, a [title], a [body] and an optional
 * [action] (usually a button).
 *
 * Fills the space it's given and centres its content. When the content is taller than the space
 * (large text, landscape) it scrolls instead of clipping, which also lets a surrounding
 * pull-to-refresh work. When the space can't hold the illustration and the text together (the
 * keyboard up, large text), the illustration goes, because the text matters more (#397). The
 * illustration is decorative, so screen readers read only the text.
 */
@Composable
fun EmptyState(
    @DrawableRes illustration: Int,
    title: String,
    body: String,
    modifier: Modifier = Modifier,
    action: (@Composable () -> Unit)? = null,
) {
    BoxWithConstraints(modifier = modifier.fillMaxSize()) {
        // The title's line, a two-line body and the gap, from the styles they use, so it grows with
        // the font scale as the text does (non-linearly at large sizes): large text gives up the picture first.
        val typography = MaterialTheme.typography
        val textSpace =
            with(LocalDensity.current) {
                typography.titleLarge.lineHeight.toDp() + typography.bodyMedium.lineHeight.toDp() * 2
            } + 8.dp
        val showIllustration = maxHeight >= ILLUSTRATION_SPACE + textSpace
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .heightIn(min = maxHeight)
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 32.dp, vertical = 24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            if (showIllustration) {
                Image(
                    painter = painterResource(illustration),
                    contentDescription = null,
                    modifier =
                        Modifier
                            .widthIn(max = ILLUSTRATION_MAX_WIDTH)
                            .fillMaxWidth()
                            .aspectRatio(ILLUSTRATION_ASPECT_RATIO)
                            .testTag(ILLUSTRATION_TAG),
                )
                Spacer(Modifier.height(24.dp))
            }
            Text(
                text = title,
                style = MaterialTheme.typography.titleLarge,
                color = MaterialTheme.colorScheme.onSurface,
                textAlign = TextAlign.Center,
                modifier = Modifier.semantics { heading() },
            )
            Spacer(Modifier.height(8.dp))
            Text(
                text = body,
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
                modifier = Modifier.widthIn(max = 360.dp),
            )
            if (action != null) {
                Spacer(Modifier.height(24.dp))
                action()
            }
        }
    }
}

/** A folder with no messages. */
@Composable
fun EmptyFolderState(modifier: Modifier = Modifier) {
    EmptyState(
        illustration = R.drawable.illustration_empty_inbox,
        title = stringResource(R.string.empty_folder_title),
        body = stringResource(R.string.empty_folder_body),
        modifier = modifier,
    )
}

/** A search that found nothing (M4-03), with what it searched said in [title] and [body] (#1339). */
@Composable
fun NoResultsState(
    modifier: Modifier = Modifier,
    title: String = stringResource(R.string.no_results_title),
    body: String = stringResource(R.string.no_results_body),
    action: (@Composable () -> Unit)? = null,
) {
    EmptyState(
        illustration = R.drawable.illustration_no_results,
        title = title,
        body = body,
        modifier = modifier,
        action = action,
    )
}

/** The start screen when no account has been added yet. */
@Composable
fun WelcomeState(
    onAddAccount: () -> Unit,
    modifier: Modifier = Modifier,
    /** Under the button: debug builds' "Load test mail" (#607); nothing in release builds. */
    extra: @Composable () -> Unit = {},
) {
    EmptyState(
        illustration = R.drawable.illustration_welcome,
        title = stringResource(R.string.welcome_title),
        body = stringResource(R.string.welcome_body),
        modifier = modifier,
        action = {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Button(onClick = onAddAccount) { Text(stringResource(R.string.welcome_add_account)) }
                extra()
            }
        },
    )
}

/**
 * The saved accounts couldn't be read at start (#792): said, with Try again, instead of the first-run screen,
 * which would look like every account was gone.
 */
@Composable
fun StartReadFailedState(
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
) {
    EmptyState(
        illustration = R.drawable.illustration_no_results,
        title = stringResource(R.string.start_read_failed_title),
        body = stringResource(R.string.start_read_failed_body),
        modifier = modifier,
        action = { Button(onClick = onRetry) { Text(stringResource(R.string.start_read_failed_retry)) } },
    )
}

// The illustrations are drawn on a 240 × 200 canvas (design/build.py).
private val ILLUSTRATION_MAX_WIDTH = 240.dp
private const val ILLUSTRATION_ASPECT_RATIO = 240f / 200f

/** Height the illustration needs: its own (200 dp at most), the gap under it and the vertical padding. */
private val ILLUSTRATION_SPACE = 200.dp + 24.dp + 48.dp

/** The test tag on the illustration (#397). */
internal const val ILLUSTRATION_TAG = "empty-state-illustration"

@Composable
private fun PreviewSurface(content: @Composable () -> Unit) {
    MailcraneTheme {
        Surface(color = MaterialTheme.colorScheme.surface, content = content)
    }
}

@Preview(name = "Light", showBackground = true)
@Preview(name = "Dark", showBackground = true, uiMode = Configuration.UI_MODE_NIGHT_YES)
@Preview(name = "Large text", showBackground = true, fontScale = 2f)
@Composable
private fun EmptyFolderStatePreview() {
    PreviewSurface { EmptyFolderState() }
}

@Preview(name = "Light", showBackground = true)
@Preview(name = "Dark", showBackground = true, uiMode = Configuration.UI_MODE_NIGHT_YES)
@Preview(name = "Large text", showBackground = true, fontScale = 2f)
@Composable
private fun NoResultsStatePreview() {
    PreviewSurface { NoResultsState() }
}

@Preview(name = "Light", showBackground = true)
@Preview(name = "Dark", showBackground = true, uiMode = Configuration.UI_MODE_NIGHT_YES)
@Preview(name = "Large text", showBackground = true, fontScale = 2f)
@Composable
private fun WelcomeStatePreview() {
    PreviewSurface { WelcomeState(onAddAccount = {}) }
}
