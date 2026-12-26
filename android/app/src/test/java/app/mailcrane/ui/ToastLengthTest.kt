package app.mailcrane.ui

import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * #1982: from Android 12 (API 31) a text toast shows at most two lines, so a long sentence is cut off at large font
 * sizes (68 characters did not fit at font scale 1.3 on a 1080 px screen). Every string a `Toast.makeText` shows is
 * therefore held to 40 characters; a longer notice belongs in a snackbar, which wraps. The strings are found by
 * reading the sources, so a new toast is checked without anyone adding it to a list.
 */
class ToastLengthTest {
    private val appDir = File(System.getProperty("user.dir")!!).absoluteFile

    private fun strings(): Map<String, String> {
        val values = File(appDir, "src/main/res/values")
        val entry = Regex("""<string\s+name="(\w+)"[^>]*>(.*?)</string>""", RegexOption.DOT_MATCHES_ALL)
        return values
            .listFiles { f -> f.name.startsWith("strings") && f.name.endsWith(".xml") }!!
            .flatMap { f -> entry.findAll(f.readText()).map { it.groupValues[1] to it.groupValues[2] }.toList() }
            .toMap()
    }

    private fun toastStringNames(): Set<String> {
        val call = Regex("""Toast\.makeText\([^)]*?R\.string\.(\w+)""", RegexOption.DOT_MATCHES_ALL)
        return File(appDir, "src/main/java")
            .walkTopDown()
            .filter { it.extension == "kt" }
            .flatMap { call.findAll(it.readText()).map { m -> m.groupValues[1] } }
            .toSet()
    }

    @Test
    fun everyToastSentenceFitsTwoLinesAtLargeText() {
        val all = strings()
        val names = toastStringNames()
        // Not vacuous: the five toasts that exist today.
        for (known in listOf(
            "share_link_refused",
            "share_needs_account",
            "open_request_account_removed",
            "link_preview_copied",
            "invite_no_calendar",
        )) {
            assertTrue("$known should be found as a toast string", known in names)
        }
        val tooLong =
            names.filter { name ->
                val text = all[name] ?: error("no string $name")
                text.replace("\\'", "'").replace("\\\"", "\"").length > 40
            }
        assertTrue("toast strings over 40 characters (Android 12 shows two lines): $tooLong", tooLong.isEmpty())
    }
}
