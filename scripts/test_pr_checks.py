"""Tests for scripts/pr_checks.py (#606). Run by `cargo xtask ci`'s design step."""

import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
import unittest.mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import pr_checks  # noqa: E402


def run_quiet(argv):
    """pr_checks.main(argv) with its output captured, as (exit code, stdout).

    A failing check prints a GitHub Actions `::error::` annotation, which is right for a real check but
    turns into a red error in the CI log when a self-test does it on purpose (#1011: dev1 chased two such
    errors inside a passing step). The tests read the annotation here instead, so a passing run shows none.
    """
    out = io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
        code = pr_checks.main(list(argv))
    return code, out.getvalue()


class LabelTests(unittest.TestCase):
    def test_an_android_change_needs_qa(self):
        labels = pr_checks.labels_for(["android/app/src/main/java/app/mailcrane/ui/MailHome.kt"])
        self.assertIn("needs-qa", labels)
        self.assertIn("area:android", labels)
        self.assertNotIn("qa-light", labels)

    def test_android_tests_only_is_qa_light_never_both(self):
        labels = pr_checks.labels_for(
            [
                "android/app/src/test/java/app/mailcrane/ui/SwipeUiTest.kt",
                "android/app/src/androidTest/java/app/mailcrane/Smoke.kt",
            ]
        )
        self.assertIn("qa-light", labels)
        self.assertNotIn("needs-qa", labels)
        # One UI file as well: needs-qa, and qa-light goes, so it can't let the change through.
        labels = pr_checks.labels_for(
            ["android/app/src/test/java/X.kt", "android/app/src/main/res/values/strings.xml"]
        )
        self.assertEqual({"needs-qa", "area:android"} & labels, {"needs-qa", "area:android"})
        self.assertNotIn("qa-light", labels)

    def test_a_docs_only_change_needs_no_qa(self):
        labels = pr_checks.labels_for(["docs/fleet.md", "README.md", "website/content/_index.md"])
        self.assertEqual(labels, {"area:docs"})

    def test_areas_and_security(self):
        labels = pr_checks.labels_for(
            [
                "core/crates/mailcrane-imap/src/tls.rs",
                ".github/workflows/ci.yml",
                "core/crates/mailcrane-core/src/account/credentials.rs",
            ]
        )
        self.assertEqual(labels, {"area:core", "area:ci", "security"})
        self.assertNotIn("security", pr_checks.labels_for(["core/crates/mailcrane-mime/src/snippet.rs"]))
        # dev-mail.md is read by an xtask test: code, not docs.
        self.assertNotIn("area:docs", pr_checks.labels_for(["docs/dev-mail.md"]))


MAIN = "android/app/src/main/java/app/mailcrane/ui/settings/"
TEST = "android/app/src/test/java/app/mailcrane/ui/settings/"
LOGIC = "package app.mailcrane.ui.settings\n\nclass SettingsViewModel {\n    fun toggle(on: Boolean) = !on\n}\n"


class QaClassifierTests(unittest.TestCase):
    """QA-1 (#1080): logic-only Android changes with their own JVM test are qa-light-ok, beside needs-qa."""

    def verdict(self, entries, contents=None, force=False):
        return pr_checks.qa_verdict(entries, contents, force)

    def test_a_view_model_and_its_test_is_light_with_the_reason(self):
        label, reason = self.verdict(
            [("modified", MAIN + "SettingsViewModel.kt"), ("modified", TEST + "SettingsViewModelTest.kt")],
            {MAIN + "SettingsViewModel.kt": LOGIC},
        )
        self.assertEqual(label, "qa-light-ok")
        self.assertEqual(reason, "logic only; `SettingsViewModel.kt` covered by `SettingsViewModelTest.kt`")
        # needs-qa stays beside it: QA still passes the head (lightly), and qa-light (QA's own record of
        # that pass) is never set by the classifier beside needs-qa.
        entries = [("modified", MAIN + "SettingsViewModel.kt"), ("modified", TEST + "SettingsViewModelTest.kt")]
        labels = pr_checks.labels_for([p for _, p in entries], entries, {MAIN + "SettingsViewModel.kt": LOGIC})
        self.assertEqual(labels, {"area:android", "needs-qa", "qa-light-ok"})

    def test_only_the_files_own_test_in_its_package_counts(self):
        main = [("modified", MAIN + "SettingsViewModel.kt")]
        contents = {MAIN + "SettingsViewModel.kt": LOGIC}
        # The same package under src/test/kotlin/ is still its own test.
        kotlin = TEST.replace("/test/java/", "/test/kotlin/") + "SettingsViewModelTest.kt"
        self.assertEqual(self.verdict(main + [("added", kotlin)], contents)[0], "qa-light-ok")
        for test in (
            TEST + "AccountViewModelTest.kt",
            # A longer class's test (#1080 review): SettingsViewModelUndoTest doesn't cover SettingsViewModel,
            # and SettingsViewModelTest doesn't cover Settings.
            TEST + "SettingsViewModelUndoTest.kt",
            # The right name in another package.
            "android/app/src/test/java/app/mailcrane/sync/SettingsViewModelTest.kt",
        ):
            label, reason = self.verdict(main + [("modified", test)], contents)
            self.assertEqual(label, "needs-qa", test)
            self.assertIn("SettingsViewModelTest.kt", reason)
        label, _ = self.verdict(
            [("modified", MAIN + "Settings.kt"), ("modified", TEST + "SettingsViewModelTest.kt")], {MAIN + "Settings.kt": LOGIC}
        )
        self.assertEqual(label, "needs-qa")

    def test_the_same_change_without_a_test_needs_qa(self):
        label, reason = self.verdict([("modified", MAIN + "SettingsViewModel.kt")], {MAIN + "SettingsViewModel.kt": LOGIC})
        self.assertEqual(label, "needs-qa")
        self.assertIn("has no `SettingsViewModelTest.kt`", reason)

    def test_every_changed_main_file_needs_its_own_test(self):
        entries = [
            ("modified", MAIN + "SettingsViewModel.kt"),
            ("modified", MAIN + "SettingsStore.kt"),
            ("modified", TEST + "SettingsViewModelTest.kt"),
        ]
        contents = {MAIN + "SettingsViewModel.kt": LOGIC, MAIN + "SettingsStore.kt": "class SettingsStore\n"}
        label, reason = self.verdict(entries, contents)
        self.assertEqual(label, "needs-qa")
        self.assertIn("SettingsStore.kt", reason)

    def test_ui_code_in_the_file_needs_qa(self):
        entries = [("modified", MAIN + "SettingsViewModel.kt"), ("modified", TEST + "SettingsViewModelTest.kt")]
        for ui in (
            "@Preview\n@Composable\nfun P() {}\n",
            "import androidx.compose.runtime.State\n",
            "val t = stringResource(R.string.x)\n",
            "val i = painterResource(id)\n",
            "context.getString(R.string.title)\n",
            "val d = R.dimen.gap\n",
            "val p = R.plurals.n\n",
            "val s = R.style.Theme\n",
            "val a = R.array.choices\n",
            "import app.mailcrane.R as AppR\n",
            "import androidx.glance.appwidget.GlanceAppWidget\n",
            "import android.widget.RemoteViews\n",
            "import android.view.View\n",
            "Toast.makeText(c, m, 0).show()\n",
            "val b = NotificationCompat.Builder(c, id)\n",
            "nm: NotificationManager\n",
            "context.startActivity(i)\n",
            "val i = Intent(Intent.ACTION_VIEW)\n",
        ):
            label, reason = self.verdict(entries, {MAIN + "SettingsViewModel.kt": LOGIC + ui})
            self.assertEqual(label, "needs-qa", ui)
            self.assertIn("has UI code", reason)

    def test_device_apis_the_review_named_need_qa(self):
        # #1080 review: notifications by their compat names, pending intents, choosers, and the
        # android.app, android.webkit, androidx.activity and androidx.work packages.
        entries = [("modified", MAIN + "SettingsViewModel.kt"), ("modified", TEST + "SettingsViewModelTest.kt")]
        for code in (
            "val m = NotificationManagerCompat.from(c)\n",
            "val ch = NotificationChannelCompat.Builder(id, 3)\n",
            "val p = PendingIntent.getActivity(c, 0, i, 0)\n",
            "val c = Intent.createChooser(i, null)\n",
            "import android.app.AlarmManager\n",
            "import android.webkit.CookieManager\n",
            "import androidx.activity.result.ActivityResultLauncher\n",
            "import androidx.work.OneTimeWorkRequest\n",
            "WorkManager.getInstance(c)\n",
            "class X(private val context: Context)\n",
        ):
            self.assertEqual(self.verdict(entries, {MAIN + "SettingsViewModel.kt": LOGIC + code})[0], "needs-qa", code)

    def test_only_imports_on_the_logic_list_are_light(self):
        # #1080 review: an allow-list, so any import nobody listed is needs-qa.
        entries = [("modified", MAIN + "SettingsViewModel.kt"), ("modified", TEST + "SettingsViewModelTest.kt")]
        for imp in (
            "import kotlinx.coroutines.flow.StateFlow",
            "import androidx.lifecycle.ViewModel",
            "import androidx.lifecycle.viewModelScope",
            "import dagger.hilt.android.lifecycle.HiltViewModel",
            "import javax.inject.Inject",
            "import java.time.Instant",
            "import app.mailcrane.core.MailCore",
            "import android.util.Log",
            "import uniffi.mailcrane_core.Folder",
        ):
            text = LOGIC.replace("\n\n", f"\n\n{imp}\n", 1)
            self.assertEqual(self.verdict(entries, {MAIN + "SettingsViewModel.kt": text})[0], "qa-light-ok", imp)
        for imp in (
            "import androidx.datastore.core.DataStore",
            "import androidx.biometric.BiometricPrompt",
            "import java.io.File",
            "import java.net.URL",
            "import java.security.KeyStore",
            "import javax.crypto.Cipher",
            "import okhttp3.OkHttpClient",
            "import android.net.Uri",
            "import android.provider.Settings",
            "import androidx.lifecycle.LiveData",
            "import android.util.LogPrinter",
            "  import org.unifiedpush.android.connector.UnifiedPush",
            "import `java`.io.File",
        ):
            text = LOGIC.replace("\n\n", f"\n\n{imp}\n", 1)
            label, reason = self.verdict(entries, {MAIN + "SettingsViewModel.kt": text})
            self.assertEqual(label, "needs-qa", imp)
            self.assertIn("outside the logic-only list", reason)
        # The app's own device-bound packages, by import.
        for imp in ("import app.mailcrane.work.SyncScheduler", "import app.mailcrane.notify.MailNotifier",
                    "import app.mailcrane.ui.navigation.Routes", "import app.mailcrane.security.AppLock"):
            text = LOGIC.replace("\n\n", f"\n\n{imp}\n", 1)
            label, reason = self.verdict(entries, {MAIN + "SettingsViewModel.kt": text})
            self.assertEqual(label, "needs-qa", imp)
            self.assertIn("background work, notification", reason)
        # An Android API by its full name, without an import.
        text = LOGIC + "val u = android.net.Uri.parse(s)\n"
        label, reason = self.verdict(entries, {MAIN + "SettingsViewModel.kt": text})
        self.assertEqual(label, "needs-qa")
        self.assertIn("full name", reason)

    def test_hidden_imports_full_names_and_device_classes_need_qa(self):
        # #1080 self-review: each of these got qa-light-ok before.
        entries = [("modified", MAIN + "SettingsViewModel.kt"), ("modified", TEST + "SettingsViewModelTest.kt")]
        for extra in (
            "import kotlin.Int; import java.io.File",
            "import /* c */ java.io.File",
            "import kotlin.io.path.writeText",
            "import kotlin.system.exitProcess",
            'val f = java.io.File("x")',
            "val c = okhttp3.OkHttpClient()",
            "fun go() = app.mailcrane.work.SyncScheduler.run()",
            'val u = "https://x"; val f = java.io.File("a")',
            "import app.mailcrane.sync.SyncWorker",
            "import app.mailcrane.ui.message.SafeWebView",
            "import app.mailcrane.ui.setup.CredentialStore",
            "fun show() = MessageScreen()",
            "fun lock() = AppLockState()",
            "fun go() = SettingsRoute.Main",
        ):
            text = LOGIC + extra + "\n"
            label, reason = self.verdict(entries, {MAIN + "SettingsViewModel.kt": text})
            self.assertEqual(label, "needs-qa", extra)
        # The plain logic file still passes, a comment and a URL string in it too.
        text = LOGIC + '// see https://example.com\nval u = "https://example.com/a"\nval n = kotlin.math.abs(-1)\n'
        self.assertEqual(self.verdict(entries, {MAIN + "SettingsViewModel.kt": text})[0], "qa-light-ok")
        # Navigation and lock state holders are needs-qa by name, without reading them.
        for name in ("NavigationState", "LockScreenState", "SettingsRouteModel", "AppNavHostState"):
            path = MAIN + "ui/settings/" + name + ".kt"
            label, _ = self.verdict([("modified", path), ("modified", TEST + name + "Test.kt")], {path: LOGIC})
            self.assertEqual(label, "needs-qa", name)

    def test_only_logic_only_paths_can_be_light(self):
        # #1080 review: an allow-list of paths. A screen, a section, a helper with another name, or a
        # file outside the app module's package is needs-qa without reading it.
        for name in ("SettingsScreen", "SettingsSection", "SettingsRow", "Theme", "Helpers", "SettingsViewModelImpl2x"):
            path = MAIN + name + ".kt"
            entries = [("modified", path), ("modified", TEST + name + "Test.kt")]
            label, reason = self.verdict(entries, {path: LOGIC})
            self.assertEqual(label, "needs-qa", name)
            self.assertIn("logic-only list", reason)
            self.assertEqual(pr_checks.qa_candidates(entries), [], name)
        for path in (
            "android/core/src/main/java/app/mailcrane/ui/settings/SettingsViewModel.kt",
            "android/app/src/main/java/com/other/SettingsViewModel.kt",
        ):
            test = path.replace("/src/main/", "/src/test/")[: -len(".kt")] + "Test.kt"
            self.assertEqual(self.verdict([("modified", path), ("modified", test)], {path: LOGIC})[0], "needs-qa", path)
        for name in ("SettingsState", "RulesParser", "DateFormatter", "AddressValidator", "ComposeModel"):
            path = MAIN + name + ".kt"
            entries = [("modified", path), ("modified", TEST + name + "Test.kt")]
            self.assertEqual(self.verdict(entries, {path: LOGIC})[0], "qa-light-ok", name)

    def test_app_components_work_and_security_code_need_qa_without_reading(self):
        # #1080 review: the application, workers, receivers and services, and security code.
        app = "android/app/src/main/java/app/mailcrane/"
        for path in (
            app + "MailcraneApplication.kt",
            app + "sync/SyncWorker.kt",
            app + "work/SyncScheduleState.kt",
            app + "push/PushReceiverState.kt",
            app + "sync/ForegroundServiceState.kt",
            app + "security/LockState.kt",
            app + "auth/TokenStore.kt",
            app + "oauth/OAuthState.kt",
            app + "crypto/KeyModel.kt",
            app + "pgp/PgpKeyState.kt",
            app + "tls/PinState.kt",
            app + "ui/setup/KeystoreState.kt",
            app + "ui/setup/CredentialStore.kt",
            app + "ui/setup/CertificateModel.kt",
            app + "ui/setup/DnsChecker.kt",
            app + "ui/setup/AuthState.kt",
            app + "ui/settings/SecretStore.kt",
        ):
            test = path.replace("/src/main/", "/src/test/")[: -len(".kt")] + "Test.kt"
            entries = [("modified", path), ("modified", test)]
            self.assertEqual(self.verdict(entries, {path: LOGIC})[0], "needs-qa", path)
            self.assertEqual(pr_checks.qa_candidates(entries), [], path)

    def test_path_patterns_match_whole_segments(self):
        # #1080 review: `**/res/**` isn't `features/`, and `**/work/**` isn't `network/`.
        self.assertTrue(pr_checks._match_segments("android/app/src/main/res/values/strings.xml", "android/**/res/**"))
        self.assertFalse(pr_checks._match_segments("android/app/src/main/java/app/mailcrane/features/X.kt", "android/**/res/**"))
        self.assertFalse(pr_checks._match_segments("android/app/src/main/java/app/mailcrane/stores/X.kt", "android/**/res/**"))
        self.assertFalse(pr_checks._match_segments("android/app/src/main/java/app/mailcrane/network/X.kt", "android/**/work/**"))
        self.assertTrue(pr_checks._match_segments("android/app/src/main/java/app/mailcrane/work/X.kt", "android/**/work/**"))
        self.assertTrue(pr_checks._match_segments("android/app/src/main/AndroidManifest.xml", "android/**/AndroidManifest.xml"))
        self.assertTrue(pr_checks._match_segments("android/app/src/main/java/a/MailNotifier.kt", "android/**/*Notifier*.kt"))
        # `*` stays inside one segment: a directory named like a file pattern doesn't match.
        self.assertFalse(pr_checks._match_segments("android/app/src/main/java/a/Widgets/X.kt", "android/**/*Widget*.kt"))
        # Under a path that only looks alike, nothing matches by accident.
        ok = MAIN.replace("/ui/settings/", "/features/stores/") + "FeatureViewModel.kt"
        test = ok.replace("/src/main/", "/src/test/")[: -len(".kt")] + "Test.kt"
        self.assertEqual(self.verdict([("modified", ok), ("modified", test)], {ok: LOGIC})[0], "qa-light-ok")

    def test_the_labels_cli_fails_closed_on_force_qa_and_unread_contents(self):
        # The CI step's inputs: force-qa from --labels, and a contents directory with no body for a file.
        with tempfile.TemporaryDirectory() as d:
            files = os.path.join(d, "files.txt")
            entries = os.path.join(d, "entries.txt")
            contents = os.path.join(d, "contents")
            reason = os.path.join(d, "reason.txt")
            os.mkdir(contents)
            main, test = MAIN + "SettingsViewModel.kt", TEST + "SettingsViewModelTest.kt"
            with open(files, "w", encoding="utf-8") as f:
                f.write(f"{main}\n{test}\n")
            with open(entries, "w", encoding="utf-8") as f:
                f.write(f"modified\t{main}\nmodified\t{test}\n")
            with open(os.path.join(contents, "manifest"), "w", encoding="utf-8") as f:
                f.write(f"1\t{main}\n")

            def run(labels):
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    code = pr_checks.main(["labels", files, "--entries", entries, "--contents", contents, "--labels", labels, "--reason", reason])
                with open(reason, encoding="utf-8") as f:
                    return code, set(out.getvalue().split()), f.read()

            # The fetch failed: no body file, so needs-qa.
            code, labels, why = run("[]")
            self.assertEqual(code, 0)
            self.assertNotIn("qa-light-ok", labels)
            self.assertTrue(why.startswith("needs-qa: "), why)
            with open(os.path.join(contents, "1"), "w", encoding="utf-8") as f:
                f.write(LOGIC)
            code, labels, why = run("[]")
            self.assertIn("qa-light-ok", labels)
            self.assertTrue(why.startswith("qa-light-ok: "), why)
            code, labels, why = run('["force-qa"]')
            self.assertNotIn("qa-light-ok", labels)
            self.assertTrue(why.startswith("needs-qa: "), why)

    def test_an_instrumented_test_alone_isnt_a_jvm_test(self):
        label, _ = self.verdict(
            [
                ("modified", MAIN + "SettingsViewModel.kt"),
                ("modified", "android/app/src/androidTest/java/app/mailcrane/SettingsViewModelTest.kt"),
            ],
            {MAIN + "SettingsViewModel.kt": LOGIC},
        )
        self.assertEqual(label, "needs-qa")

    def test_resources_manifest_and_sensitive_paths_need_qa_without_reading(self):
        for path in (
            "android/app/src/main/res/values/strings.xml",
            "android/app/src/main/res/drawable/ic_x.xml",
            "android/app/src/main/AndroidManifest.xml",
            "android/app/src/main/java/app/mailcrane/ui/message/MessageScreen.kt",
            "android/app/src/main/java/app/mailcrane/ui/message/SafeWebView.kt",
            "android/app/src/main/java/app/mailcrane/notify/MailNotifier.kt",
            "android/app/src/main/java/app/mailcrane/widget/InboxWidget.kt",
            "android/app/src/main/java/app/mailcrane/navigation/Routes.kt",
            # Notifications, widgets and entry points by file name, outside those packages.
            "android/app/src/main/java/app/mailcrane/sync/SyncNotifications.kt",
            "android/app/src/main/java/app/mailcrane/inbox/InboxWidgetReceiver.kt",
            "android/app/src/main/java/app/mailcrane/sync/SyncService.kt",
            "android/app/src/main/java/app/mailcrane/MainActivity.kt",
            "android/app/build.gradle.kts",
            "android/app/src/debug/java/app/mailcrane/DebugOnly.kt",
        ):
            entries = [("modified", path), ("modified", TEST + "AnythingTest.kt")]
            self.assertEqual(self.verdict(entries, {path: LOGIC})[0], "needs-qa", path)
            self.assertEqual(pr_checks.qa_candidates(entries), [], path)

    def test_the_sensitive_files_still_exist(self):
        root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
        for path in pr_checks.SENSITIVE_ANDROID_FILES:
            self.assertTrue(os.path.isfile(os.path.join(root, path)), f"{path} moved: update SENSITIVE_ANDROID_FILES")

    def test_force_qa_is_never_light(self):
        entries = [("modified", MAIN + "SettingsViewModel.kt"), ("modified", TEST + "SettingsViewModelTest.kt")]
        label, reason = self.verdict(entries, {MAIN + "SettingsViewModel.kt": LOGIC}, force=True)
        self.assertEqual(label, "needs-qa")
        self.assertIn("force-qa", reason)
        labels = pr_checks.labels_for([p for _, p in entries], entries, {MAIN + "SettingsViewModel.kt": LOGIC}, True)
        self.assertIn("needs-qa", labels)
        self.assertNotIn("qa-light-ok", labels)
        # Tests only, too (#1080 review): force-qa comes before the tests-only answer.
        self.assertEqual(self.verdict([("modified", TEST + "SettingsViewModelTest.kt")], force=True)[0], "needs-qa")

    def test_a_deleted_or_renamed_main_file_needs_qa_and_an_unread_one_too(self):
        test = ("modified", TEST + "SettingsViewModelTest.kt")
        for status in ("removed", "renamed"):
            self.assertEqual(self.verdict([(status, MAIN + "SettingsViewModel.kt"), test], {})[0], "needs-qa", status)
        # Not fetched, or the fetch failed (a 404 too): never light.
        self.assertEqual(self.verdict([("modified", MAIN + "SettingsViewModel.kt"), test], {})[0], "needs-qa")
        label, reason = self.verdict([("modified", MAIN + "SettingsViewModel.kt"), test], {MAIN + "SettingsViewModel.kt": None})
        self.assertEqual(label, "needs-qa")
        self.assertIn("couldn't be read", reason)

    def test_a_deleted_test_doesnt_cover(self):
        entries = [("modified", MAIN + "SettingsViewModel.kt"), ("removed", TEST + "SettingsViewModelTest.kt")]
        self.assertEqual(self.verdict(entries, {MAIN + "SettingsViewModel.kt": LOGIC})[0], "needs-qa")

    def test_more_than_thirty_files_need_qa_without_fetching(self):
        entries = [("modified", f"{MAIN}Logic{n}ViewModel.kt") for n in range(31)]
        entries += [("modified", f"{TEST}Logic{n}ViewModelTest.kt") for n in range(31)]
        contents = {p: LOGIC for s, p in entries}
        self.assertEqual(self.verdict(entries, contents)[0], "needs-qa")
        self.assertEqual(pr_checks.qa_candidates(entries), [])
        self.assertEqual(len(pr_checks.qa_candidates(entries[1:31] + entries[32:])), 30)

    def test_tests_only_stays_light_and_no_android_is_no_verdict(self):
        self.assertEqual(self.verdict([("modified", TEST + "XTest.kt")])[0], "qa-light")
        self.assertEqual(self.verdict([("modified", "core/crates/x/src/lib.rs")]), (None, None))

    def test_a_path_in_the_reason_cant_break_out_of_its_backticks(self):
        _, reason = self.verdict([("modified", MAIN + "Odd`<b>\nName.kt")], {})
        self.assertNotIn("<b>", reason)
        self.assertEqual(reason.count("`"), 2)

    def test_the_command_reads_entries_contents_and_labels(self):
        with tempfile.TemporaryDirectory() as tmp:
            files = os.path.join(tmp, "files.txt")
            entries = os.path.join(tmp, "entries.txt")
            contents = os.path.join(tmp, "contents")
            reason = os.path.join(tmp, "reason.txt")
            os.mkdir(contents)
            paths = [MAIN + "SettingsViewModel.kt", TEST + "SettingsViewModelTest.kt"]
            with open(files, "w", encoding="utf-8") as f:
                f.write("\n".join(paths) + "\n")
            with open(entries, "w", encoding="utf-8") as f:
                f.write("".join(f"modified\t{p}\n" for p in paths))
            with open(os.path.join(contents, "manifest"), "w", encoding="utf-8") as f:
                f.write(f"1\t{paths[0]}\n")
            with open(os.path.join(contents, "1"), "w", encoding="utf-8") as f:
                f.write(LOGIC)
            self.assertEqual(self.run_main(["qa-candidates", entries]), [paths[0]])
            out = self.run_main(["labels", files, "--entries", entries, "--contents", contents, "--labels", '["fleet"]', "--reason", reason])
            self.assertEqual(out, ["area:android", "needs-qa", "qa-light-ok"])
            with open(reason, encoding="utf-8") as f:
                self.assertTrue(f.read().startswith("qa-light-ok: logic only; "))
            out = self.run_main(["labels", files, "--entries", entries, "--contents", contents, "--labels", '["force-qa"]'])
            self.assertIn("needs-qa", out)
            self.assertNotIn("qa-light-ok", out)
            # A listed file that failed to fetch has no body: needs-qa.
            os.remove(os.path.join(contents, "1"))
            self.assertIn("needs-qa", self.run_main(["labels", files, "--entries", entries, "--contents", contents]))
            # The old one-argument form still works: no contents, so needs-qa.
            self.assertIn("needs-qa", self.run_main(["labels", files]))

    def run_main(self, argv):
        import contextlib
        import io

        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            self.assertEqual(pr_checks.main(argv), 0)
        return buf.getvalue().split()


class FragmentTests(unittest.TestCase):
    def test_code_without_a_fragment_fails_with_a_clear_message(self):
        problem = pr_checks.fragment_problem(["core/crates/mailcrane-store/src/lib.rs"], set())
        self.assertIsNotNone(problem)
        self.assertIn("docs/changelog.d/", problem)
        self.assertIn("no-changelog", problem)

    def test_a_fragment_or_the_label_passes(self):
        files = ["android/app/src/main/java/X.kt", "docs/changelog.d/553.feature.md"]
        self.assertIsNone(pr_checks.fragment_problem(files, set()))
        self.assertIsNone(pr_checks.fragment_problem(["core/x.rs"], {"no-changelog"}))

    def test_changes_outside_the_app_need_none(self):
        for files in (["docs/fleet.md"], ["android/app/src/test/java/X.kt"], [".github/workflows/ci.yml"]):
            self.assertIsNone(pr_checks.fragment_problem(files, set()), files)


class QaGateTests(unittest.TestCase):
    def test_needs_qa_waits_until_verified_or_light(self):
        self.assertIsNotNone(pr_checks.qa_gate_problem({"needs-qa", "fleet"}))
        self.assertIsNone(pr_checks.qa_gate_problem({"needs-qa", "qa-verified"}))
        self.assertIsNone(pr_checks.qa_gate_problem({"needs-qa", "qa-light"}))
        self.assertIsNone(pr_checks.qa_gate_problem({"area:docs"}))


class MainTests(unittest.TestCase):
    def run_main(self, *argv):
        code, self.last_output = run_quiet(argv)
        return code

    def test_a_push_to_the_prs_app_code_makes_qa_stale(self):
        pr = ["android/app/src/main/kotlin/a/Inbox.kt", "android/app/src/test/kotlin/a/InboxTest.kt"]
        self.assertTrue(pr_checks.qa_is_stale(pr, ["android/app/src/main/kotlin/a/Inbox.kt"]))
        # Only the PR's tests changed: QA's verdict on the app still holds.
        self.assertFalse(pr_checks.qa_is_stale(pr, ["android/app/src/test/kotlin/a/InboxTest.kt"]))
        # A merge of main brings main's files, not the PR's.
        self.assertFalse(
            pr_checks.qa_is_stale(pr, ["android/app/src/main/kotlin/a/Other.kt", "core/x.rs", ""])
        )
        # A push that couldn't be compared counts as stale.
        self.assertTrue(pr_checks.qa_is_stale(pr, None))
        self.assertFalse(pr_checks.qa_is_stale(["core/x.rs"], None))

    def test_the_commands(self):
        with tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False, encoding="utf-8") as f:
            f.write("core/crates/mailcrane-core/src/lib.rs\n")
            files = f.name
        try:
            self.assertEqual(self.run_main("fragment", files, json.dumps([])), 1)
            # A real failing check still annotates: the line is there, only kept out of the log.
            self.assertTrue(self.last_output.startswith("::error::"), self.last_output)
            self.assertIn("changelog fragment", self.last_output)
            self.assertEqual(self.run_main("fragment", files, json.dumps(["no-changelog"])), 0)
            self.assertNotIn("::error::", self.last_output)
            self.assertEqual(self.run_main("labels", files), 0)
        finally:
            os.unlink(files)
        self.assertEqual(self.run_main("qa-gate", json.dumps(["needs-qa"])), 1)
        self.assertIn("::error::Waiting for QA", self.last_output)
        self.assertEqual(self.run_main("qa-gate", json.dumps(["needs-qa", "qa-verified"])), 0)
        self.assertEqual(self.run_main("nonsense"), 2)
        self.assertEqual(self.run_main("--warn"), 2)

    def test_the_new_commands_and_warn(self):
        d = tempfile.mkdtemp()

        def put(name, text):
            path = os.path.join(d, name)
            with open(path, "w", encoding="utf-8") as f:
                f.write(text)
            return path

        m = "core/crates/mailcrane-store/migrations/"
        status = put("status.txt", "A\t" + m + "0037_b.sql\nM\tcore/crates/mailcrane-mime/src/auth.rs\n")
        body = put("body.md", "Closes #5\n")
        diff = put("diff.txt", "")
        main = put("main.txt", m + "0036_a.sql\n")
        prs = put("prs.json", json.dumps({"complete": True, "prs": [{"number": 1, "added": [m + "0037_c.sql"]}]}))
        cut = put("cut.json", json.dumps({"complete": False, "prs": []}))
        comments = put("comments.json", json.dumps([]))
        self.assertEqual(self.run_main("path-table", status, body, "false", diff, "[]", "someone"), 1)
        self.assertEqual(self.run_main("--warn", "path-table", status, body, "false", diff, "[]", "x"), 0)
        self.assertEqual(self.run_main("fixture", status, "[]", body), 1)
        self.assertEqual(self.run_main("--warn", "fixture", status, "[]", body), 0)
        self.assertEqual(self.run_main("closes", body), 0)
        self.assertEqual(self.run_main("spec-paths", comments, "fleet"), 0)
        self.assertEqual(self.run_main("migration-clash", "2", status, main, prs), 1)
        self.assertEqual(self.run_main("migration-clash", "1", status, main, prs), 0)
        self.assertEqual(self.run_main("migration-clash", "2", status, main, cut), 0, "a cut list only warns")



STRUCT_DIFF = """diff --git a/core/crates/mailcrane-store/src/model.rs b/core/crates/mailcrane-store/src/model.rs
--- a/core/crates/mailcrane-store/src/model.rs
+++ b/core/crates/mailcrane-store/src/model.rs
@@ -1,20 +1,24 @@
 /// A draft.
 pub struct Draft {
     pub id: DraftId,
+    pub priority: Priority,
     pub body: String,
     inner: Inner,
+    hidden: bool,
 }
 impl Draft {
+    pub fn priority(&self) -> Priority { self.priority }
 }
 pub enum State {
     Open,
+    Snoozed { until: i64 },
     Closed,
 }
+pub struct Brand {
+    pub new_field: u8,
+}
"""

MIG = "core/crates/mailcrane-store/migrations/"
TABLE = "## Path coverage (rule 123)\n\n| path | test |\n|---|---|\n| drafts save/get | drafts::tests::priority_round_trips |\n"


class NewFieldTests(unittest.TestCase):
    def test_new_pub_fields_and_variants_on_existing_items_are_found(self):
        self.assertEqual(
            pr_checks.new_fields(STRUCT_DIFF),
            [
                ("core/crates/mailcrane-store/src/model.rs", "pub priority: Priority,"),
                ("core/crates/mailcrane-store/src/model.rs", "Snoozed { until: i64 },"),
            ],
            "a private field, a method and a whole new struct don't count",
        )

    def test_other_crates_and_test_files_are_ignored(self):
        for path in (
            "core/crates/mailcrane-mime/src/model.rs",
            "core/crates/mailcrane-store/tests/repo.rs",
            "core/crates/mailcrane-core/src/sync/incremental_tests.rs",
        ):
            diff = STRUCT_DIFF.replace("core/crates/mailcrane-store/src/model.rs", path)
            self.assertEqual(pr_checks.new_fields(diff), [], path)

    def test_a_brace_in_a_string_or_comment_doesnt_end_the_struct(self):
        diff = (
            "+++ b/core/crates/mailcrane-core/src/a.rs\n"
            " pub struct A {\n"
            '     pub label: &\'static str, // "}" closes nothing\n'
            "+    pub colour: Colour,\n"
            " }\n"
        )
        self.assertEqual(len(pr_checks.new_fields(diff)), 1)

    def test_a_changed_field_or_variant_isnt_new(self):
        # #1101 review: a type change, a reformatted variant and a reorder add no name.
        diff = (
            "+++ b/core/crates/mailcrane-store/src/a.rs\n"
            " pub struct A {\n"
            "-    pub id: u32,\n"
            "+    pub id: u64,\n"
            "     pub name: String,\n"
            "-    pub kept: bool,\n"
            "+    pub kept: bool,\n"
            " }\n"
            " pub enum S {\n"
            "-    Open,\n"
            "+    Open { since: i64 },\n"
            " }\n"
        )
        self.assertEqual(pr_checks.new_fields(diff), [])

    def test_an_edited_header_and_an_attribute_still_count(self):
        diff = (
            "+++ b/core/crates/mailcrane-core/src/a.rs\n"
            "-pub struct A {\n"
            "+pub struct A<'a> {\n"
            "     pub id: u32,\n"
            "+    pub label: &'a str,\n"
            " }\n"
            " pub enum S {\n"
            "     Open,\n"
            "+    #[default] Snoozed,\n"
            " }\n"
        )
        self.assertEqual(
            [line for _, line in pr_checks.new_fields(diff)],
            ["pub label: &'a str,", "#[default] Snoozed,"],
        )


class PathTableTests(unittest.TestCase):
    MIGRATION = ["A\t" + MIG + "0037_x.sql", "M\tcore/crates/mailcrane-store/src/repo.rs"]

    def problem(self, status=None, body="", spec=False, diff="", labels=(), author=""):
        return pr_checks.path_table_problem(
            self.MIGRATION if status is None else status, body, spec, diff, set(labels), author
        )

    def test_the_spec_table(self):
        self.assertIn("store migration", self.problem(), "migration added, no section")
        header_only = "## Path coverage\n\n| path | test |\n|---|---|\n"
        self.assertIsNotNone(self.problem(body=header_only), "only the header and separator")
        for empty in ("TODO", "-", "", "n/a", "?", "`TODO`"):
            body = f"## Path coverage\n\n| path | test |\n|---|---|\n| send | {empty} |\n"
            self.assertIsNotNone(self.problem(body=body), f"last cell {empty!r}")
        self.assertIsNone(self.problem(body=TABLE), "a row naming a test")
        self.assertIsNone(self.problem(body=TABLE.replace("## Path", "### Path")), "### heading")
        bare = "## Path coverage\n\npath | test\n---|---\nsend | outbox::tests::sends\n"
        self.assertIsNone(self.problem(body=bare), "a table without outer pipes (#1101 review)")
        self.assertIsNotNone(self.problem(body="<!--\n" + TABLE + "-->\n"), "only inside a comment")
        for st in ("M", "D"):
            self.assertIsNone(self.problem(status=[f"{st}\t{MIG}0003_x.sql"]), f"a migration {st}")
        self.assertIn("spec", self.problem(status=["M\tcore/x.rs"], spec=True), "spec_paths, no migration")
        self.assertIsNone(self.problem(status=["A\t" + MIG + "0037_x.sql", "M\tdocs/a.md"][1:], spec=True))

    def test_docs_only_and_renovate_are_exempt(self):
        self.assertIsNone(self.problem(status=["M\tdocs/fleet.md", "A\tREADME.md"], spec=True))
        self.assertIsNone(self.problem(author="app/renovate"))
        many = ["M\tdocs/x%d.md" % k for k in range(100)]
        self.assertIsNotNone(self.problem(status=many, spec=True), "100 files may be cut short")

    def test_the_field_trigger_and_its_label(self):
        status = ["M\tcore/crates/mailcrane-store/src/model.rs"]
        self.assertIn("field or variant", self.problem(status=status, diff=STRUCT_DIFF))
        self.assertIn("no-new-field", self.problem(status=status, diff=STRUCT_DIFF))
        self.assertIsNone(self.problem(status=status, diff=STRUCT_DIFF, labels=["no-new-field"]))
        self.assertIsNone(self.problem(status=status, diff=STRUCT_DIFF, body=TABLE))
        # The label waives only the field heuristic, never a migration.
        self.assertIsNotNone(self.problem(labels=["no-new-field"]))

    def test_the_problem_says_how_to_rerun(self):
        self.assertIn("gh run rerun", self.problem())


class SpecPathsTests(unittest.TestCase):
    def test_closing_issues(self):
        body = "Closes #12\nFixes #13, resolves #14\n<!-- Closes #99 -->\nCloses #15\nCloses #16\nCloses #12"
        self.assertEqual(pr_checks.closing_issues(body), ["12", "13", "14", "15"])

    def test_only_the_fleet_accounts_spec_comment_counts(self):
        spec = {"user": {"login": "fleet"}, "body": "**mailbot.spec: spec.**\n\n**Paths (rule 123)**\n- drafts"}
        self.assertTrue(pr_checks.spec_lists_paths([spec], "fleet"))
        self.assertFalse(pr_checks.spec_lists_paths([dict(spec, user={"login": "someone"})], "fleet"))
        self.assertFalse(pr_checks.spec_lists_paths([dict(spec, body="**mailbot.lead:** **Paths (rule 123)**")], "fleet"))
        self.assertFalse(pr_checks.spec_lists_paths([dict(spec, body="**mailbot.spec:** no marker")], "fleet"))
        self.assertFalse(pr_checks.spec_lists_paths([spec], ""), "no fleet account: nothing counts")
        marked = dict(spec, body="<!-- mailcrane:spec -->\nSpec for this.\n\n**Paths (rule 123)**\n- send")
        self.assertTrue(pr_checks.spec_lists_paths([marked], "fleet"), "the spec marker counts too")


class FixtureTests(unittest.TestCase):
    SRC = "M\tcore/crates/mailcrane-mime/src/auth.rs"

    def test_the_spec_cases(self):
        self.assertIsNone(pr_checks.fixture_problem(["M\tcore/crates/mailcrane-mime/tests/parse.rs"], set(), ""))
        self.assertIsNone(pr_checks.fixture_problem([self.SRC, "A\ttests/fixtures/mime/x.eml"], set(), ""))
        self.assertIsNone(pr_checks.fixture_problem([self.SRC, "M\ttests/fixtures/mime/y.eml"], set(), ""))
        self.assertIn("fixture", pr_checks.fixture_problem([self.SRC, "D\ttests/fixtures/mime/x.eml"], set(), ""))
        self.assertIn("No fixture", pr_checks.fixture_problem([self.SRC], {"no-fixture"}, ""))
        self.assertIn("No fixture", pr_checks.fixture_problem([self.SRC], {"no-fixture"}, "No fixture: short"))
        self.assertIn("isn't labelled", pr_checks.fixture_problem([self.SRC], set(), "No fixture: a long enough reason"))
        self.assertIsNone(
            pr_checks.fixture_problem(
                [self.SRC],
                {"no-fixture"},
                "No fixture: refactor, no behaviour change; the oracle is the parser-equivalence test",
            )
        )

    def test_the_sanitiser_and_other_crates_dont_count(self):
        for path in (
            "core/crates/mailcrane-mime/src/sanitize.rs",
            "core/crates/mailcrane-mime/src/sanitize/visible.rs",
            "core/crates/mailcrane-mime/src/auth/tests.rs",
            "core/crates/mailcrane-core/src/phishing.rs",
        ):
            self.assertIsNone(pr_checks.fixture_problem(["M\t" + path], set(), ""), path)


class MigrationClashTests(unittest.TestCase):
    MAIN = [MIG + "0035_draft_attachments.sql", MIG + "0036_trusted_image_senders.sql"]

    def test_the_younger_pr_fails_and_is_told_the_next_free_number(self):
        others = [{"number": 1027, "added": [MIG + "0037_colour.sql"]}, {"number": 1050, "added": [MIG + "0038_x.sql"]}]
        later = pr_checks.migration_clash_problem(1040, [MIG + "0037_other.sql"], others, self.MAIN)
        self.assertIn("#1027 already uses 0037", later)
        self.assertIn("0039", later, "after main's 0036 and the open PRs' 0037 and 0038")
        older = [{"number": 1040, "added": [MIG + "0037_other.sql"]}]
        self.assertIsNone(pr_checks.migration_clash_problem(1027, [MIG + "0037_colour.sql"], older, self.MAIN))

    def test_two_younger_prs_are_told_different_numbers(self):
        # #1101 review: pr-sweep's plan, in PR order after the unbroken run.
        others = lambda me: [o for o in (
            {"number": 1027, "added": [MIG + "0037_colour.sql"]},
            {"number": 1040, "added": [MIG + "0037_a.sql"]},
            {"number": 1045, "added": [MIG + "0037_b.sql"]},
        ) if o["number"] != me]
        a = pr_checks.migration_clash_problem(1040, [MIG + "0037_a.sql"], others(1040), self.MAIN)
        b = pr_checks.migration_clash_problem(1045, [MIG + "0037_b.sql"], others(1045), self.MAIN)
        self.assertIn("to 0038", a)
        self.assertIn("to 0039", b)
        # Past a gap: an open PR at 0040 doesn't push the suggestion past it.
        gap = others(1040) + [{"number": 1050, "added": [MIG + "0040_x.sql"]}]
        self.assertIn("to 0038", pr_checks.migration_clash_problem(1040, [MIG + "0037_a.sql"], gap, self.MAIN))
        # Without main's list, no number: pr-sweep's row.
        self.assertIn("pr-sweep", pr_checks.migration_clash_problem(1040, [MIG + "0037_a.sql"], others(1040)))

    def test_29_novembers_clash_replayed(self):
        # #950 and #978 both added 0033 on 29 Nov: the younger, #978, fails; #950 passes.
        a950 = [MIG + "0033_draft_priority.sql"]
        a978 = [MIG + "0033_trusted_image_senders.sql"]
        self.assertIn("#950 already uses 0033", pr_checks.migration_clash_problem(978, a978, [{"number": 950, "added": a950}]))
        self.assertIsNone(pr_checks.migration_clash_problem(950, a950, [{"number": 978, "added": a978}]))

    def test_no_clash_cases(self):
        others = [{"number": 1027, "added": [MIG + "0037_colour.sql"]}]
        self.assertIsNone(pr_checks.migration_clash_problem(1040, [], others), "adds no migration")
        self.assertIsNone(pr_checks.migration_clash_problem(1040, [MIG + "0038_y.sql"], others), "different numbers")
        self.assertIsNone(pr_checks.migration_clash_problem(1040, [MIG + "0037_a.sql"], []), "no other PR")
        self.assertIsNone(
            pr_checks.migration_clash_problem(1040, [MIG + "0037_a.sql"], [{"number": 1027, "added": []}]),
            "the other PR only modifies an old migration (not listed as added)",
        )


class QaStatusGateTests(unittest.TestCase):
    """#762: with QA's per-commit status given, the labels don't decide."""

    def test_needs_qa_without_a_pass_on_the_head_waits_even_with_the_label(self):
        self.assertIsNotNone(pr_checks.qa_gate_problem({"needs-qa", "qa-verified"}, qa_passed=False))

    def test_a_pass_on_the_head_satisfies_it_without_any_label(self):
        self.assertIsNone(pr_checks.qa_gate_problem({"needs-qa"}, qa_passed=True))

    def test_no_needs_qa_never_waits(self):
        self.assertIsNone(pr_checks.qa_gate_problem({"area:core"}, qa_passed=False))

    def test_the_command_takes_the_status(self):
        self.assertEqual(run_quiet(["qa-gate", '["needs-qa", "qa-light"]', "false"])[0], 1)
        self.assertEqual(run_quiet(["qa-gate", '["needs-qa"]', "true"])[0], 0)


class QaPassedTests(unittest.TestCase):
    """#762 review: the status counts only from the fleet's account, and never without one."""

    def status(self, state="success", login="fleet-account", context="mailbot-qa/passed"):
        return {"context": context, "state": state, "creator": {"login": login}}

    def test_a_success_by_the_fleet_account_counts(self):
        self.assertTrue(pr_checks.qa_passed([self.status()], "fleet-account"))

    def test_without_a_fleet_account_nothing_counts(self):
        self.assertFalse(pr_checks.qa_passed([self.status()], ""))

    def test_a_status_by_anyone_else_does_not_count(self):
        self.assertFalse(pr_checks.qa_passed([self.status(login="github-actions[bot]")], "fleet-account"))

    def test_the_newest_for_the_context_decides(self):
        statuses = [self.status(state="failure"), self.status()]
        self.assertFalse(pr_checks.qa_passed(statuses, "fleet-account"))

    def test_other_contexts_are_ignored(self):
        self.assertFalse(pr_checks.qa_passed([self.status(context="mailbot-review/cleared")], "fleet-account"))


class QueueGateTests(unittest.TestCase):
    """#1111: a queued fleet PR merges only with review's clearance, and for android/ QA's pass, on its
    current head, set by the fleet's account."""

    HEAD = "b" * 40

    def pr(self, labels=("fleet",), files=("core/src/lib.rs",)):
        return {
            "headRefOid": self.HEAD,
            "labels": [{"name": n} for n in labels],
            "files": [{"path": p} for p in files],
        }

    def status(self, context, state="success", login="fleet-account"):
        return {"context": context, "state": state, "creator": {"login": login}}

    REVIEW = "mailbot-review/cleared"
    QA = "mailbot-qa/passed"

    def gate(self, pr, statuses, fleet="fleet-account"):
        return pr_checks.queue_gate_problem(7, pr, statuses, fleet)

    def test_a_covered_core_pr_passes(self):
        self.assertIsNone(self.gate(self.pr(), [self.status(self.REVIEW)]))

    def test_clearance_only_on_the_old_head_is_refused(self):
        # The statuses are the current head's: none there.
        problem = self.gate(self.pr(), [])
        self.assertIn("#7: the queued head bbbbbbb has no review clearance", problem)
        self.assertIn("rule 100", problem)

    def test_an_android_pr_needs_qa_on_this_head(self):
        pr = self.pr(files=("android/app/src/main/A.kt",))
        self.assertIn("no QA pass", self.gate(pr, [self.status(self.REVIEW)]))
        self.assertIsNone(self.gate(pr, [self.status(self.QA), self.status(self.REVIEW)]))

    def test_both_missing_are_named(self):
        pr = self.pr(files=("android/x.kt",))
        self.assertIn("review clearance / QA pass", self.gate(pr, []))

    def test_a_list_cut_short_may_hide_android(self):
        pr = self.pr(files=[f"docs/p{i}.md" for i in range(100)])
        pr["changedFiles"] = 150
        self.assertIn("QA pass", self.gate(pr, [self.status(self.REVIEW)]))

    def test_a_full_list_of_120_non_android_files_passes(self):
        # #2435: ci.yml's step reads the full list past gh's 100, so a long PR with no android/ file needs no QA pass.
        pr = self.pr(files=[f"docs/p{i}.md" for i in range(120)])
        pr["changedFiles"] = 120
        self.assertIsNone(self.gate(pr, [self.status(self.REVIEW)]))

    def test_an_android_file_at_position_110_needs_qa(self):
        files = [f"docs/p{i}.md" for i in range(120)]
        files[109] = "android/app/src/main/A.kt"
        pr = self.pr(files=files)
        pr["changedFiles"] = 120
        self.assertIn("QA pass", self.gate(pr, [self.status(self.REVIEW)]))
        self.assertIsNone(self.gate(pr, [self.status(self.REVIEW), self.status(self.QA)]))

    def test_a_list_left_short_by_a_failed_read_fails_closed(self):
        # The step leaves pr.json as gh wrote it: 100 files and changedFiles 120.
        pr = self.pr(files=[f"docs/p{i}.md" for i in range(100)])
        pr["changedFiles"] = 120
        self.assertIn("no QA pass", self.gate(pr, [self.status(self.REVIEW)]))

    def test_more_than_3000_files_fails_closed(self):
        # The REST list stops at 3000 names: changedFiles 3001 stays above them.
        pr = self.pr(files=[f"docs/p{i}.md" for i in range(3000)])
        pr["changedFiles"] = 3001
        self.assertIn("QA pass", self.gate(pr, [self.status(self.REVIEW)]))

    def test_a_rename_out_of_android_needs_qa(self):
        # The step lists a renamed file's old path under previous_files, so core/x.kt moved from android/x.kt counts.
        pr = self.pr(files=("core/x.kt",))
        pr["previous_files"] = [{"path": "android/x.kt"}]
        pr["changedFiles"] = 1
        self.assertIn("QA pass", self.gate(pr, [self.status(self.REVIEW)]))

    def test_no_changed_files_count_and_a_list_of_100_counts_as_cut_short(self):
        # Without `changedFiles` a list that long can't be known to be whole; a short one is taken as it is.
        pr = self.pr(files=[f"docs/p{i}.md" for i in range(100)])
        self.assertIn("QA pass", self.gate(pr, [self.status(self.REVIEW)]))
        self.assertIsNone(self.gate(self.pr(files=[f"docs/p{i}.md" for i in range(99)]), [self.status(self.REVIEW)]))

    def test_exactly_100_files_isnt_cut_short(self):
        # #1116 review: the same rule as merge.ps1, or such a PR would be queued and ejected in turn.
        pr = self.pr(files=[f"docs/p{i}.md" for i in range(100)])
        pr["changedFiles"] = 100
        self.assertIsNone(self.gate(pr, [self.status(self.REVIEW)]))

    def test_a_status_set_by_someone_else_doesnt_count(self):
        problem = self.gate(self.pr(), [self.status(self.REVIEW, login="github-actions[bot]")])
        self.assertIn("review clearance", problem)

    def test_a_later_failure_takes_the_clearance_back(self):
        statuses = [self.status(self.REVIEW, state="failure"), self.status(self.REVIEW)]
        self.assertIn("review clearance", self.gate(self.pr(), statuses))

    def test_a_pr_without_the_fleet_label_isnt_checked(self):
        self.assertIsNone(self.gate(self.pr(labels=("security",), files=("android/x.kt",)), []))

    def test_taking_the_label_off_doesnt_skip_a_fleet_authors_pr(self):
        # #1115 review: merge.ps1 decides by author, so the gate does too.
        pr = self.pr(labels=())
        pr["author"] = {"login": "fleet-account"}
        self.assertIn("review clearance", self.gate(pr, []))

    def test_renovate_is_gated_like_merge_ps1_takes_it(self):
        pr = self.pr(labels=("dependencies",))
        pr["author"] = {"login": "app/renovate"}
        self.assertIn("review clearance", self.gate(pr, []))
        self.assertIsNone(self.gate(pr, [self.status(self.REVIEW)]))

    def test_no_fleet_account_fails_closed_naming_the_variable(self):
        problem = self.gate(self.pr(), [self.status(self.REVIEW)], fleet="")
        self.assertIn("FLEET_ACCOUNT", problem)
        self.assertIn("fails closed", problem)

    def test_the_command_line_fails_on_a_problem(self):
        import json
        import tempfile

        with tempfile.TemporaryDirectory() as d:
            pr_path = os.path.join(d, "pr.json")
            st_path = os.path.join(d, "statuses.json")
            with open(pr_path, "w", encoding="utf-8") as f:
                json.dump(self.pr(), f)
            with open(st_path, "w", encoding="utf-8") as f:
                json.dump([], f)
            code, out = run_quiet(["queue-gate", "7", pr_path, st_path, "fleet-account"])
            self.assertEqual(code, 1)
            self.assertTrue(out.startswith("::error::"), out)
            with open(st_path, "w", encoding="utf-8") as f:
                json.dump([self.status(self.REVIEW)], f)
            self.assertEqual(run_quiet(["queue-gate", "7", pr_path, st_path, "fleet-account"])[0], 0)


class SelfReviewTests(unittest.TestCase):
    """#1200: a ready fleet PR's body has the self-review line in the one form merge.ps1 reads."""

    CODE = ["scripts/pr_checks.py"]

    def problem(self, body, draft=False, labels=("fleet",), paths=None, author="level-98"):
        return pr_checks.self_review_problem(body, draft, set(labels), paths or self.CODE, author)

    def test_the_exact_form_passes(self):
        self.assertIsNone(self.problem("Closes #1\nSelf-review: done (8 findings, 6 fixed)\n"))
        self.assertIsNone(self.problem("  Self-review: done (1 finding, 0 fixed)\r\nkept one: see below"))

    def test_a_leading_byte_order_mark_is_no_part_of_the_body(self):
        # #2365: PowerShell 5.1's Set-Content -Encoding utf8 starts a body with U+FEFF; merge.ps1 reads it without.
        self.assertIsNone(self.problem("\ufeffSelf-review: done (8 findings, 6 fixed)\nCloses #1"))
        self.assertIsNone(self.problem("\ufeff\ufeffSelf-review: done (8 findings, 6 fixed)"))
        self.assertIsNotNone(self.problem("\ufeffCloses #1"))
        self.assertIsNotNone(self.problem("x\ufeffSelf-review: done (8 findings, 6 fixed)"))

    def test_the_form_with_a_level_passes(self):
        # #1615: the line may record the /code-review level; the old form above stays valid.
        self.assertIsNone(self.problem("Closes #1\nSelf-review: done (high, 8 findings, 6 fixed)\n"))
        self.assertIsNone(self.problem("Self-review: done (High, 8 findings, 6 fixed)"))
        self.assertIsNone(self.problem("Self-review: done (medium, 1 finding, 1 fixed)"))
        self.assertIsNone(self.problem("Self-review: done (max, 0 findings, 0 fixed)"))
        for level in ("low", "xhigh", "ultra", "Medium"):
            self.assertIsNone(self.problem(f"Self-review: done ({level}, 2 findings, 2 fixed)"), level)

    def test_a_level_does_not_loosen_the_numbers(self):
        bodies = (
            "Self-review: done (high, <n> findings, <m> fixed)",
            "Self-review: done (high 8 findings, 6 fixed)",
            "Self-review: done (high, 8 findings)",
            "Self-review: done (, 8 findings, 6 fixed)",
            "Self-review: done (high, high, 8 findings, 6 fixed)",
            "Self-review: done (high-ish, 8 findings, 6 fixed)",
            "Self-review: done (8 findings, 6 fixed, high)",
            # Only the skill's levels: a word saying no review ran isn't one (#962's case).
            "Self-review: done (skipped, 0 findings, 0 fixed)",
            "Self-review: done (pending, 0 findings, 0 fixed)",
            "Self-review: done (none, 0 findings, 0 fixed)",
        )
        for body in bodies:
            self.assertIsNotNone(self.problem(body), body)

    def test_remarks_inside_the_brackets_fail_and_say_where_they_go(self):
        problem = self.problem("Self-review: done (8 findings, 6 fixed, 1 kept)")
        self.assertIn("Self-review: done (<level>, <n> findings, <m> fixed)", problem)
        self.assertIn("without a level is accepted", problem)
        self.assertIn("BEFORE you push", problem)
        self.assertNotIn("exactly this form", problem)
        self.assertIn("next line", problem)

    def test_the_pattern_is_not_loosened(self):
        bodies = (
            "Self-review: done (0 findings",
            "Self-review: done",
            "Self-review: done (<n> findings, <m> fixed)",
            "Notes. Self-review: done (2 findings, 2 fixed)",
            "",
            None,
        )
        for body in bodies:
            self.assertIsNotNone(self.problem(body), body)

    def test_a_line_in_an_html_comment_does_not_count(self):
        self.assertIsNotNone(self.problem("<!--\nSelf-review: done (4 findings, 4 fixed)\n-->"))

    def test_drafts_other_prs_and_exempt_ones_are_not_failed(self):
        self.assertIsNone(self.problem("", draft=True))
        self.assertIsNone(self.problem("", labels=()))
        self.assertIsNone(self.problem("", paths=["docs/fleet.md", "README.md"]))
        self.assertIsNone(self.problem("", author="app/renovate"))

    def test_a_missing_or_empty_pattern_file_refuses(self):
        # #1223: an empty pattern would match any body, so the check fails closed.
        with tempfile.TemporaryDirectory() as d:
            empty = os.path.join(d, "empty.pattern")
            with open(empty, "w", encoding="utf-8") as f:
                f.write("  \n")
            for path in (os.path.join(d, "missing.pattern"), empty):
                with unittest.mock.patch.object(pr_checks, "SELF_REVIEW_PATTERN_FILE", path):
                    problem = self.problem("Closes #1\nSelf-review: done (8 findings, 6 fixed)\n")
                    self.assertIn("missing or empty", problem or "", path)
                    # Exempt PRs are still not failed.
                    self.assertIsNone(self.problem("", paths=["docs/fleet.md"]))

    def test_a_bom_is_dropped_and_undecodable_bytes_refuse(self):
        # #1223 review: merge.ps1's Get-Content drops a BOM, so Python does too; bytes that aren't UTF-8
        # refuse cleanly rather than with a traceback.
        with open(pr_checks.SELF_REVIEW_PATTERN_FILE, encoding="utf-8") as f:
            real = f.read()
        with tempfile.TemporaryDirectory() as d:
            bom, bad = os.path.join(d, "bom.pattern"), os.path.join(d, "bad.pattern")
            with open(bom, "w", encoding="utf-8-sig") as f:
                f.write(real)
            with open(bad, "wb") as f:
                f.write(b"\xff\xfe\x00junk")
            with unittest.mock.patch.object(pr_checks, "SELF_REVIEW_PATTERN_FILE", bom):
                self.assertIsNone(self.problem("Self-review: done (2 findings, 2 fixed)"))
            with unittest.mock.patch.object(pr_checks, "SELF_REVIEW_PATTERN_FILE", bad):
                self.assertIn("missing or empty", self.problem("Self-review: done (2 findings, 2 fixed)") or "")

    def test_letter_case_counts(self):
        # #1223: Python, grep -E and merge.ps1 (-cnotmatch) all read the pattern case-sensitively.
        self.assertIsNotNone(self.problem("self-review: done (1 finding, 1 fixed)"))
        self.assertIsNotNone(self.problem("Self-Review: DONE (1 finding, 1 fixed)"))

    def test_the_pattern_comes_from_the_shared_file(self):
        path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fleet", "self-review.pattern")
        with open(path, encoding="utf-8") as f:
            self.assertEqual(pr_checks.self_review_pattern(), f.read().strip())

    def test_the_command(self):
        with tempfile.TemporaryDirectory() as d:
            body, files, labels = os.path.join(d, "body"), os.path.join(d, "files"), os.path.join(d, "labels")
            with open(files, "w", encoding="utf-8") as f:
                f.write("core/src/lib.rs\n")
            with open(labels, "w", encoding="utf-8") as f:
                f.write('["fleet", "other"]')
            with open(body, "w", encoding="utf-8") as f:
                f.write("Self-review: done (8 findings, 6 fixed, 1 kept)")
            code, out = run_quiet(["self-review", body, "false", labels, files, "level-98"])
            self.assertEqual(code, 1)
            self.assertTrue(out.startswith("::error::"), out)
            self.assertEqual(run_quiet(["self-review", body, "true", labels, files, "level-98"])[0], 0)
            with open(body, "w", encoding="utf-8") as f:
                f.write("Self-review: done (8 findings, 6 fixed)\n1 kept: the rename")
            self.assertEqual(run_quiet(["self-review", body, "false", labels, files, "level-98"])[0], 0)


if __name__ == "__main__":
    unittest.main()
