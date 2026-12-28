package app.mailcrane.ui.compose

import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Icon
import androidx.compose.material3.InputChip
import androidx.compose.material3.InputChipDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.AutocryptRecommendation
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.text.ltrDirection
import app.mailcrane.ui.text.ltrIsolate
import app.mailcrane.ui.text.ownDirection

/**
 * A To, Cc or Bcc field. Finished addresses show as chips; invalid ones use the error colour and an
 * error icon, so the state never relies on colour alone.
 *
 * The label and [trailing] sit on the first line of chips, however many lines they take, and the empty field
 * shares a line with the chips until it is focused or holds text, so one short recipient doesn't make the row
 * two lines tall (#1304).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun RecipientField(
    label: String,
    state: RecipientFieldState,
    onInput: (String) -> Unit,
    onCommit: () -> Unit,
    onRemove: (Int) -> Unit,
    onBackspaceWhenEmpty: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    trailing: (@Composable () -> Unit)? = null,
    /** Each chip's Autocrypt recommendation (#529), for a key mark; null shows none (the crypto flag off). */
    keyOf: (RecipientChip) -> AutocryptRecommendation? = { null },
    /** Whether a chip's address is outside the From account's own domains (#3020), for a tint and its label. */
    isOutside: (RecipientChip) -> Boolean = { false },
) {
    val focusManager = LocalFocusManager.current
    var focused by remember { mutableStateOf(false) }
    val fieldFocus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    // The first line of chips, as laid out: the label and the trailing are centred on it. It is as tall as its
    // tallest item, the field's line when the field is on it, or only a chip when the field has wrapped (#1890
    // review). Not floored at 48 dp: at a small font the field's line is shorter, and the label must stay level
    // with it. Before the first layout, the field's line from its text style (its text line and 12 dp above and
    // below).
    val density = LocalDensity.current
    val textLine = MaterialTheme.typography.bodyLarge.lineHeight
    val placed = remember { mutableStateMapOf<Int, ItemSpan>() }
    val line =
        firstLineHeight(placed.filterKeys { it == FIELD_KEY || it < state.chips.size }.values)
            ?.let { with(density) { it.toDp() } }
            ?: with(density) { textLine.toDp() + 24.dp }
    Row(
        modifier =
            modifier
                // A tap on the row's empty space (the label, the padding, beside the chips) types into the
                // field and brings the keyboard back. A gesture, not clickable, so the chips and the field keep
                // their own semantics for TalkBack; their own taps don't reach it.
                .pointerInput(enabled, keyboard, fieldFocus) {
                    if (enabled) {
                        detectTapGestures {
                            fieldFocus.requestFocus()
                            keyboard?.show()
                        }
                    }
                }.padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.Top,
    ) {
        Box(Modifier.heightIn(min = line), contentAlignment = Alignment.CenterStart) {
            Text(
                text = label,
                style = MaterialTheme.typography.bodyLarge,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.widthIn(min = 48.dp).padding(end = 8.dp),
            )
        }
        FlowRow(
            modifier = Modifier.weight(1f),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
            itemVerticalAlignment = Alignment.CenterVertically,
        ) {
            state.chips.forEachIndexed { index, chip ->
                Box(Modifier.onPlaced { placed[index] = ItemSpan.of(it) }) {
                    RecipientChipView(
                        chip = chip,
                        enabled = enabled,
                        onRemove = { onRemove(index) },
                        key = keyOf(chip),
                        outside = isOutside(chip),
                    )
                }
            }
            BasicTextField(
                value = state.input,
                onValueChange = onInput,
                enabled = enabled,
                singleLine = true,
                textStyle = MaterialTheme.typography.bodyLarge.copy(color = MaterialTheme.colorScheme.onSurface),
                cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
                keyboardOptions =
                    KeyboardOptions(
                        keyboardType = KeyboardType.Email,
                        imeAction = ImeAction.Next,
                        autoCorrectEnabled = false,
                    ),
                keyboardActions =
                    KeyboardActions(onNext = {
                        onCommit()
                        focusManager.moveFocus(FocusDirection.Down)
                    }),
                modifier =
                    Modifier
                        .onPlaced { placed[FIELD_KEY] = ItemSpan.of(it) }
                        .weight(1f)
                        // Room to type once it is in use; until then it fits beside a short chip (#1304).
                        .widthIn(min = if (focused || state.input.isNotEmpty()) 96.dp else 48.dp)
                        .focusRequester(fieldFocus)
                        // 12 dp above and below a 24 dp line: a 48 dp touch target (M6-01, #1048).
                        .padding(vertical = 12.dp)
                        .semantics { contentDescription = label }
                        .onFocusChanged {
                            // Leaving the field finishes what was typed.
                            if (focused && !it.isFocused) onCommit()
                            focused = it.isFocused
                        }.onPreviewKeyEvent {
                            val backspace = it.type == KeyEventType.KeyDown && it.key == Key.Backspace
                            if (backspace && state.input.isEmpty() && state.chips.isNotEmpty()) {
                                onBackspaceWhenEmpty()
                                true
                            } else {
                                false
                            }
                        },
            )
        }
        if (trailing != null) {
            // Exactly the first line's height, centred on it: a button taller than a chip at large text (its own
            // 48 dp touch target) reaches into the row's padding rather than pushing its centre down (#1890 review).
            Box(Modifier.height(line).wrapContentHeight(unbounded = true), contentAlignment = Alignment.Center) {
                trailing()
            }
        }
    }
}

/** Where the field's span is kept among the chips' (by index) for [firstLineHeight]. */
private const val FIELD_KEY = -1

/** An item's top and bottom in the chips' FlowRow, in pixels. */
internal data class ItemSpan(
    val top: Float,
    val bottom: Float,
) {
    companion object {
        fun of(coordinates: LayoutCoordinates): ItemSpan {
            val top = coordinates.positionInParent().y
            return ItemSpan(top, top + coordinates.size.height)
        }
    }
}

/**
 * The height of a FlowRow's first line from its items' [spans], or null before any is placed (#1890 review). The
 * item that ends first is on the first line, and so is every item that starts before it ends; an item on a later
 * line starts below the whole first line. The line runs from 0 to the lowest bottom among them.
 */
internal fun firstLineHeight(spans: Collection<ItemSpan>): Float? {
    val firstEnd = spans.minOfOrNull { it.bottom } ?: return null
    // An item with no height (a zero-height measure) ends where it starts: the line is then as tall as it is.
    return spans.filter { it.top < firstEnd }.maxOfOrNull { it.bottom } ?: firstEnd
}

@Composable
private fun RecipientChipView(
    chip: RecipientChip,
    enabled: Boolean,
    onRemove: () -> Unit,
    key: AutocryptRecommendation? = null,
    outside: Boolean = false,
) {
    val invalid = !chip.isValid
    // Outside the account's own domains (#3020): tinted, and said in words, so colour is never the only sign.
    val tinted = outside && !invalid
    // A valid chip with a recommendation (#529): marked with the shield when its recipient has a key.
    val hasKey = !invalid && key != null && key != AutocryptRecommendation.DISABLE
    val described =
        if (invalid) {
            stringResource(R.string.compose_recipient_invalid, isolate(chip.label))
        } else {
            chip.email.takeIf { chip.shownName.isNotBlank() }?.let { "${isolate(chip.shownName)}, ${ltrIsolate(it)}" }
                ?: chip.label
        }
    val withKey =
        when {
            invalid || key == null -> described
            hasKey -> stringResource(R.string.pgp_compose_chip_has_key, described)
            else -> stringResource(R.string.pgp_compose_chip_no_key, described)
        }
    val description = if (tinted) stringResource(R.string.compose_chip_outside, withKey) else withKey
    val removeLabel = stringResource(R.string.compose_remove_recipient, isolate(chip.label))
    InputChip(
        selected = false,
        onClick = {},
        enabled = enabled,
        label = {
            val addressShown = !invalid && chip.email.isNotBlank() && chip.shownName.isBlank()
            Text(
                chip.label,
                // An address is never cut (#2273, #1908): a chip that clipped it read "ceo%40bank.example" with
                // "@evil.example" hidden, or just "third" at large text. It wraps onto more lines instead, so the
                // domain that gets the mail is always on screen. A name, or an invalid entry (which can be a long
                // paste and gets no mail), is on one line and says when it's cut; a name's address is in the
                // description.
                maxLines = if (addressShown) Int.MAX_VALUE else 1,
                overflow = if (addressShown) TextOverflow.Clip else TextOverflow.Ellipsis,
                style = if (addressShown) ltrDirection() else ownDirection(),
            )
        },
        leadingIcon =
            if (invalid) {
                {
                    Icon(
                        painter = painterResource(R.drawable.ic_mc_error),
                        contentDescription = null,
                        // onErrorContainer keeps contrast on the chip in light and dark themes.
                        tint = MaterialTheme.colorScheme.onErrorContainer,
                        modifier = Modifier.size(InputChipDefaults.IconSize),
                    )
                }
            } else if (hasKey) {
                {
                    Icon(
                        painter = painterResource(R.drawable.ic_mc_shield),
                        contentDescription = null,
                        modifier = Modifier.size(InputChipDefaults.IconSize).testTag("compose-chip-key"),
                    )
                }
            } else {
                null
            },
        trailingIcon = {
            Icon(
                painter = painterResource(R.drawable.ic_mc_close),
                contentDescription = removeLabel,
                modifier =
                    Modifier
                        .size(InputChipDefaults.IconSize)
                        .clickable(
                            enabled = enabled,
                            role = Role.Button,
                            onClickLabel = removeLabel,
                            onClick = onRemove,
                        ),
            )
        },
        colors =
            if (invalid) {
                InputChipDefaults.inputChipColors(
                    containerColor = MaterialTheme.colorScheme.errorContainer,
                    labelColor = MaterialTheme.colorScheme.onErrorContainer,
                    trailingIconColor = MaterialTheme.colorScheme.onErrorContainer,
                )
            } else if (tinted) {
                InputChipDefaults.inputChipColors(
                    containerColor = MaterialTheme.colorScheme.tertiaryContainer,
                    labelColor = MaterialTheme.colorScheme.onTertiaryContainer,
                    leadingIconColor = MaterialTheme.colorScheme.onTertiaryContainer,
                    trailingIconColor = MaterialTheme.colorScheme.onTertiaryContainer,
                )
            } else {
                InputChipDefaults.inputChipColors()
            },
        border =
            if (invalid) {
                InputChipDefaults.inputChipBorder(
                    enabled = enabled,
                    selected = false,
                    borderColor = MaterialTheme.colorScheme.error,
                )
            } else {
                InputChipDefaults.inputChipBorder(enabled = enabled, selected = false)
            },
        modifier =
            Modifier
                .semantics { contentDescription = description }
                .then(if (tinted) Modifier.testTag("compose-chip-outside") else Modifier),
    )
}
