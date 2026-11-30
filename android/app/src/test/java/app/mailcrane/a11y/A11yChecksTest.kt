package app.mailcrane.a11y

import android.app.Application
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.mailcrane.R
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** [assertAccessible] catches each kind of problem it claims to, so a passing screen means something. */
@OptIn(ExperimentalLayoutApi::class)
// Real text measurement, so line breaks are the device's (#1048): legacy graphics lays text out on one line.
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class A11yChecksTest {
    @get:Rule
    val compose = createComposeRule()

    private fun problems(): String =
        assertThrows(AssertionError::class.java) { compose.assertAccessible("sample") }.message.orEmpty()

    @Test
    fun aGoodScreenPasses() {
        compose.setContent {
            Column {
                Text("Title", modifier = Modifier.semantics { heading() })
                IconButton(onClick = {}) {
                    Icon(painterResource(R.drawable.ic_mc_back), contentDescription = "Back")
                }
            }
        }
        compose.assertAccessible("good")
    }

    @Test
    fun anUnlabelledIconButtonIsCaught() {
        compose.setContent {
            Column {
                Text("Title", modifier = Modifier.semantics { heading() })
                IconButton(onClick = {}) { Icon(painterResource(R.drawable.ic_mc_back), contentDescription = null) }
            }
        }
        assertTrue(problems().contains("unlabelled control"))
    }

    @Test
    fun aSmallTouchTargetIsCaught() {
        compose.setContent {
            Column {
                Text("Title", modifier = Modifier.semantics { heading() })
                Box(Modifier.size(24.dp).clickable {}) { Text("x") }
            }
        }
        assertTrue(problems().contains("touch target under 48dp"))
    }

    @Test
    fun textCutOffAndAMissingHeadingAreCaught() {
        compose.setContent {
            Box(Modifier.height(20.dp)) {
                Text("A line of text far too tall for its box", fontSize = 40.sp)
            }
        }
        val found = problems()
        assertTrue(found, found.contains("text cut off"))
        assertTrue(found, found.contains("no heading"))
    }

    // #995: no line break inside a word.

    @Test
    fun aWordSqueezedIntoANarrowColumnIsCaught() {
        compose.setContent {
            Column {
                Text("Title", modifier = Modifier.semantics { heading() })
                // As the banner squeezed beside its button at 2.0: too narrow for "Remote".
                Text("Remote images are hidden", fontSize = 16.sp, modifier = Modifier.width(36.dp))
            }
        }
        assertTrue(problems().contains("word broken across lines"))
    }

    @Test
    fun textThatWrapsBetweenWordsPasses() {
        compose.setContent {
            Column {
                Text("Title", modifier = Modifier.semantics { heading() })
                // Narrow enough that each text wraps, so line breaks are really checked (#1048 review).
                FlowRow(Modifier.width(80.dp)) {
                    Text("Remote images are hidden", fontSize = 16.sp)
                    Text("Load remote images", fontSize = 16.sp)
                }
            }
        }
        compose.assertAccessible("wrapped")
        val layouts = mutableListOf<TextLayoutResult>()
        compose
            .onNodeWithText("Remote images are hidden")
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action
            ?.invoke(layouts)
        assertTrue("it wrapped", layouts.single().lineCount > 1)
    }

    @Test
    fun aSentencesLastWordIsStillAWord() {
        // #1048 review: "hidden." with its full stop isn't address-like.
        compose.setContent {
            Column {
                Text("Title", modifier = Modifier.semantics { heading() })
                Text("Images hidden.", fontSize = 16.sp, modifier = Modifier.width(36.dp))
            }
        }
        // The cut word itself is reported ("hid|den." or wherever it breaks), not only "Images" (#1048 review).
        assertTrue(problems().replace("|", "").contains("\"hidden.\""))
    }

    // #1050: text clipped sideways is caught; an ellipsis isn't.

    @Test
    fun textClippedSidewaysIsCaught() {
        compose.setContent {
            Column {
                Text("Title", modifier = Modifier.semantics { heading() })
                Text(
                    "A label far too long",
                    softWrap = false,
                    overflow = TextOverflow.Clip,
                    modifier = Modifier.width(60.dp),
                )
            }
        }
        assertTrue(problems().contains("text clipped sideways"))
    }

    @Test
    fun anEllipsisIsOnPurpose() {
        compose.setContent {
            Column {
                Text("Title", modifier = Modifier.semantics { heading() })
                Text(
                    "A subject far too long",
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.width(60.dp),
                )
            }
        }
        compose.assertAccessible("ellipsis")
    }

    @Test
    fun anEllipsizedLineTallerThanItsBoxIsCaught() {
        // #1084: a one-line title in a bar shorter than its line is drawn cut off, ellipsis or not (#1106 review).
        compose.setContent {
            Column {
                Text("Title", modifier = Modifier.semantics { heading() })
                Text(
                    "A subject far too long",
                    fontSize = 32.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.width(60.dp).height(16.dp),
                )
            }
        }
        assertTrue(problems().contains("text cut off"))
    }

    @Test
    fun aLineEllipsizedAtItsStartOrMiddleThatFitsPasses() {
        // #1106 review: shortened on purpose like an end ellipsis, so not cut off.
        compose.setContent {
            Column {
                Text("Title", modifier = Modifier.semantics { heading() })
                for (overflow in listOf(TextOverflow.StartEllipsis, TextOverflow.MiddleEllipsis)) {
                    Text(
                        "averylongaddress@example.org",
                        fontSize = 16.sp,
                        maxLines = 1,
                        overflow = overflow,
                        modifier = Modifier.width(80.dp),
                    )
                }
            }
        }
        compose.assertAccessible("start and middle ellipsis")
    }

    @Test
    fun anAddressTooLongForTheLineMayBreak() {
        compose.setContent {
            Column {
                Text("Title", modifier = Modifier.semantics { heading() })
                Text("averylongaddress@example.org", fontSize = 24.sp, modifier = Modifier.width(80.dp))
            }
        }
        compose.assertAccessible("address")
    }
}
