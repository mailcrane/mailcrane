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
        intArrayOf(
            0x00AD, 0x034F, 0x061C, 0x115F, 0x1160, 0x17B4, 0x17B5, 0x180B, 0x180D, 0x180E, 0x180F, 0x200B,
            0x202A, 0x2060, 0x2065, 0x2066, 0x206F, 0x3164, 0xFE00, 0xFE0E, 0xFE0F, 0xFEFF, 0xFFA0, 0xFFF0,
            0xFFF8, 0x1BCA0, 0x1D17A, 0xE0000, 0xE0001, 0xE0002, 0xE001F, 0xE0020, 0xE0080, 0xE0100, 0xE01EF,
            0xE01F0, 0xE0FFF, 0x16FE4,
        )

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
