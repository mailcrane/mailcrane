package app.mailcrane.a11y

import android.app.Application
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.test.junit4.createComposeRule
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

/** [assertAccessible] catches each kind of problem it claims to, so a passing screen means something. */
@OptIn(ExperimentalLayoutApi::class)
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
                Row(Modifier.width(120.dp)) {
                    Text("Remote images are hidden", fontSize = 32.sp, modifier = Modifier.weight(1f))
                    Text("Load remote images", fontSize = 32.sp)
                }
            }
        }
        assertTrue(problems().contains("word broken across lines"))
    }

    @Test
    fun textThatWrapsBetweenWordsPasses() {
        compose.setContent {
            Column {
                Text("Title", modifier = Modifier.semantics { heading() })
                FlowRow(Modifier.width(200.dp)) {
                    Text("Remote images are hidden", fontSize = 16.sp)
                    Text("Load remote images", fontSize = 16.sp)
                }
            }
        }
        compose.assertAccessible("wrapped")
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
