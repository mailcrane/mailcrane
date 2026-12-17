package app.mailcrane.ui.text

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The app's invisible-character check reads the same Default_Ignorable_Code_Point ranges as the core's
 * `mailcrane_mime::is_default_ignorable` (#1498). The code points are the core test's `DEFAULT_IGNORABLE_SAMPLES`
 * (mailcrane-mime `filename.rs`): one or two of each range of Unicode 15's DerivedCoreProperties.txt, unassigned ranges
 * included, plus KHITAN SMALL SCRIPT FILLER U+16FE4.
 */
class DefaultIgnorableParityTest {
    private val samples =
        (
            "00AD 034F 061C 115F 1160 17B4 17B5 180B 180D 180E 180F 200B 202A 2060 2065 2066 206F 3164 FE00 FE0E " +
                "FE0F FEFF FFA0 FFF0 FFF8 1BCA0 1D17A E0000 E0001 E0002 E001F E0020 E0080 E0100 E01EF E01F0 E0FFF 16FE4"
        ).split(' ').map { it.toInt(16) }

    @Test
    fun everyCoreDefaultIgnorableIsInvisibleInTheApp() {
        for (c in samples) {
            val text = String(Character.toChars(c))
            assertFalse("U+%04X".format(c), hasVisibleCharacter(text))
            assertFalse("U+%04X".format(c), hasVisibleCharacter("$text$text"))
        }
    }

    @Test
    fun aLetterBesideThemStaysVisible() {
        for (c in samples) {
            assertTrue("U+%04X".format(c), hasVisibleCharacter("a" + String(Character.toChars(c))))
        }
    }
}
