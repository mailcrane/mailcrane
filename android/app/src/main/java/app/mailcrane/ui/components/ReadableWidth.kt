package app.mailcrane.ui.components

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.widthIn
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

/**
 * The widest a form or body of text grows on a wide screen (#1451): past this, lines get too long to read and
 * fields stretch far from their labels. Narrower screens use their whole width.
 */
val ReadableMaxWidth = 720.dp

/** Fills the width it is given, up to [ReadableMaxWidth]; the parent centres it. */
fun Modifier.readableWidth(): Modifier = widthIn(max = ReadableMaxWidth).fillMaxWidth()
