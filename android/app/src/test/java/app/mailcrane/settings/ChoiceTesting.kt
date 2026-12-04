package app.mailcrane.settings

import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.SemanticsNodeInteractionsProvider
import androidx.compose.ui.test.and
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText

/** A radio button: in Settings, only a choice in an open [ChoiceDialog] (or the rule editor) is one (#1281). */
internal val isRadioButton = SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.RadioButton)

/** The [ChoiceRow] titled [title]. */
internal fun SemanticsNodeInteractionsProvider.choiceRow(title: String): SemanticsNodeInteraction =
    onNode(hasTestTag(CHOICE_ROW_TAG) and hasText(title))

/** The labels of the open [ChoiceDialog]'s choices, top to bottom. */
internal fun SemanticsNodeInteractionsProvider.choiceLabels(): List<String> =
    onAllNodes(isRadioButton).fetchSemanticsNodes().map { it.config[SemanticsProperties.Text].first().text }

/** The choice labelled [label] in the open [ChoiceDialog]. */
internal fun SemanticsNodeInteractionsProvider.choice(label: String): SemanticsNodeInteraction =
    onNode(isRadioButton and hasText(label))
