package app.mailcrane.settings

import android.app.Application
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class LicencesScreenTest {
    @get:Rule
    val compose = createComposeRule()

    private val sample =
        """
        {"texts":{"rust-0":{"id":"MIT","text":"Copyright (c) Example\nPermission is hereby granted"},
                  "spdx-Apache-2.0":{"id":"Apache-2.0","text":"Apache License\nVersion 2.0"},
                  "spdx-MPL-2.0":{"id":"MPL-2.0","text":"Mozilla Public License Version 2.0"}},
         "libraries":[
           {"name":"androidx.core:core","version":"1.17.0","kind":"android","licence":"Apache-2.0","text":"spdx-Apache-2.0","url":""},
           {"name":"Public Suffix List","version":"2026-12-05_07-17-00_UTC","kind":"data","licence":"MPL-2.0","text":"spdx-MPL-2.0","url":"https://publicsuffix.org/list/"},
           {"name":"tokio","version":"1.48.0","kind":"rust","licence":"MIT","text":"rust-0","url":"https://example.org/tokio"}]}
        """.trimIndent()

    @Test
    fun parsesTheGeneratedFile() {
        val l = OssLicences.parse(sample)
        assertEquals(listOf("androidx.core:core", "Public Suffix List", "tokio"), l.libraries.map { it.name })
        assertEquals("rust", l.libraries[2].kind)
        assertEquals("https://publicsuffix.org/list/", l.libraries[1].url)
        assertEquals("", l.libraries[0].url)
        assertTrue(l.texts.getValue("rust-0").startsWith("Copyright (c) Example"))
    }

    @Test
    fun malformedFilesGiveAnEmptyList() {
        for (bad in listOf("", "{", "[]", """{"texts":{}}""", """{"texts":[],"libraries":[]}""")) {
            assertEquals(bad, OssLicences.EMPTY, OssLicences.parse(bad))
        }
    }

    @Test
    fun listsLibrariesAndOpensTheirLicence() {
        compose.setContent { MailcraneTheme { LicencesContent(OssLicences.parse(sample), onBack = {}) } }
        compose.onNodeWithText("Rust library 1.48.0 · MIT").assertIsDisplayed()
        compose.onNodeWithText("Android library 1.17.0 · Apache-2.0").assertIsDisplayed()
        compose.onNodeWithText("tokio").performClick()
        compose.onNodeWithText("Permission is hereby granted", substring = true).assertIsDisplayed()
        compose.onNodeWithText("https://example.org/tokio", substring = true).assertIsDisplayed()
    }

    // Bundled third-party data (#1655): its own row text, and its source above the licence.
    @Test
    fun listsBundledDataWithItsSource() {
        compose.setContent { MailcraneTheme { LicencesContent(OssLicences.parse(sample), onBack = {}) } }
        compose.onNodeWithText("Mailcrane is built with 3 open-source", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Data 2026-12-05_07-17-00_UTC · MPL-2.0").assertIsDisplayed()
        compose.onNodeWithText("Public Suffix List").performClick()
        compose.onNodeWithText("Source:").assertIsDisplayed()
        // The address alone, with no bidi controls to paste along when copied.
        compose.onNodeWithText("https://publicsuffix.org/list/").assertIsDisplayed()
        compose.onNodeWithText("Mozilla Public License Version 2.0").assertIsDisplayed()
    }

    // An Android library has no source address: no "Source:" line.
    @Test
    fun noSourceLineWithoutAnAddress() {
        compose.setContent { MailcraneTheme { LicencesContent(OssLicences.parse(sample), onBack = {}) } }
        compose.onNodeWithText("androidx.core:core").performClick()
        compose.onNodeWithText("Apache License", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Source:", substring = true).assertDoesNotExist()
    }

    // The build's own file: generated from the real dependencies, so it must parse and list both halves.
    @Test
    fun theBundledFileListsRustAndAndroidLibraries() {
        val l = OssLicences.load(ApplicationProvider.getApplicationContext())
        assertTrue("libraries: ${l.libraries.size}", l.libraries.size > 50)
        assertTrue(l.libraries.any { it.kind == "rust" && it.name == "tokio" })
        assertTrue(l.libraries.any { it.kind == "android" && it.name.startsWith("androidx.") })
        assertTrue(l.libraries.all { l.texts[it.textKey].orEmpty().isNotBlank() })
    }

    // The MPL-2.0 data compiled into the core (#1655) is listed with the version the vendored
    // files state, read here from the files themselves, and where its source is.
    @Test
    fun theBundledFileListsTheVendoredData() {
        val data = OssLicences.load(ApplicationProvider.getApplicationContext()).libraries.filter { it.kind == "data" }
        val names = data.map { it.name }.sorted()
        assertEquals(listOf("Mozilla ISPDB (Thunderbird autoconfig)", "Public Suffix List"), names)
        assertTrue(data.all { it.licence == "MPL-2.0" && it.url.startsWith("https://") })

        var root = File(System.getProperty("user.dir")!!).absoluteFile
        while (!File(root, "core/crates").isDirectory) root = root.parentFile ?: error("no core/crates above")

        fun header(
            path: String,
            prefix: String,
        ): String {
            val line = File(root, path).readLines().first { it.startsWith(prefix) }
            return line.removePrefix(prefix).replace("`", "").trim()
        }

        val psl = header("core/crates/mailcrane-mime/data/public_suffix_list.dat", "// VERSION:")
        assertEquals(psl, data.single { it.name == "Public Suffix List" }.version)
        val commit = header("core/crates/mailcrane-core/data/ispdb/SOURCE.md", "- Commit:").substringBefore(' ')
        val ispdb = data.single { it.name.startsWith("Mozilla ISPDB") }.version
        assertTrue("$ispdb vs $commit", ispdb.startsWith(commit.take(12)))
    }
}
