package app.mailcrane.ui.theme

import androidx.compose.ui.graphics.ImageBitmap
import app.mailcrane.contacts.ContactPhotos
import app.mailcrane.contacts.NoContactPhotos
import app.mailcrane.settings.AppSettings
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.settings.MailboxDensity
import app.mailcrane.settings.ThemeMode
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class ThemeViewModelTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun followsTheAppearanceSettings() =
        runTest {
            val settings = FakeAppSettings()
            val vm = ThemeViewModel(settings, FakePhotos)
            assertEquals(Appearance(), vm.appearance.value)
            assertTrue(vm.ready.value)
            settings.setThemeMode(ThemeMode.DARK)
            settings.setDynamicColor(false)
            settings.setDarkMessageBodies(true)
            val expected = Appearance(ThemeMode.DARK, dynamicColor = false, darkMessageBodies = true)
            assertEquals(expected, vm.appearance.value)
        }

    @Test
    fun densityAndContactPhotosFollowTheSettings() =
        runTest {
            val settings = FakeAppSettings()
            val vm = ThemeViewModel(settings, FakePhotos)
            assertEquals(MailboxDensity.COMFORTABLE, vm.mailboxDensity.value)
            // Off by default: no contact is read, whatever the permission.
            assertSame(NoContactPhotos, vm.contactPhotos.value)
            settings.setMailboxDensity(MailboxDensity.COMPACT)
            settings.setContactPhotos(true)
            assertEquals(MailboxDensity.COMPACT, vm.mailboxDensity.value)
            assertSame(FakePhotos, vm.contactPhotos.value)
            settings.setContactPhotos(false)
            assertSame(NoContactPhotos, vm.contactPhotos.value)
        }

    /** #1142: nothing is a default before the stored values are read; then they are exactly what was stored. */
    @Test
    fun nothingIsADefaultBeforeTheStoredValuesAreRead() =
        runTest {
            val stored = FakeAppSettings()
            stored.setThemeMode(ThemeMode.DARK)
            stored.setDynamicColor(false)
            stored.setMailboxDensity(MailboxDensity.COMPACT)
            stored.setContactPhotos(true)
            val read = CompletableDeferred<Unit>()
            val vm = ThemeViewModel(SlowSettings(stored, read), FakePhotos)
            assertFalse(vm.ready.value)
            assertNull(vm.appearance.value)
            assertNull(vm.mailboxDensity.value)
            assertNull(vm.contactPhotos.value)
            read.complete(Unit)
            assertTrue(vm.ready.value)
            assertEquals(Appearance(ThemeMode.DARK, dynamicColor = false), vm.appearance.value)
            assertEquals(MailboxDensity.COMPACT, vm.mailboxDensity.value)
            assertSame(FakePhotos, vm.contactPhotos.value)
        }

    /** #1142: one value still unread keeps [ThemeViewModel.ready] false. */
    @Test
    fun notReadyUntilEveryValueIsRead() =
        runTest {
            val read = CompletableDeferred<Unit>()
            val stored = FakeAppSettings()
            val settings =
                object : AppSettings by stored {
                    override val mailboxDensity: Flow<MailboxDensity> = stored.mailboxDensity.after(read)
                }
            val vm = ThemeViewModel(settings, FakePhotos)
            assertEquals(Appearance(), vm.appearance.value)
            assertFalse(vm.ready.value)
            read.complete(Unit)
            assertTrue(vm.ready.value)
        }
}

/** [stored]'s appearance, density and photo values, each first given only once [read] completes: a slow DataStore. */
private class SlowSettings(
    stored: FakeAppSettings,
    read: CompletableDeferred<Unit>,
) : AppSettings by stored {
    override val themeMode: Flow<ThemeMode> = stored.themeMode.after(read)
    override val dynamicColor: Flow<Boolean> = stored.dynamicColor.after(read)
    override val darkMessageBodies: Flow<Boolean> = stored.darkMessageBodies.after(read)
    override val mailboxDensity: Flow<MailboxDensity> = stored.mailboxDensity.after(read)
    override val contactPhotos: Flow<Boolean> = stored.contactPhotos.after(read)
}

private fun <T> Flow<T>.after(read: CompletableDeferred<Unit>): Flow<T> =
    flow {
        read.await()
        emitAll(this@after)
    }

private object FakePhotos : ContactPhotos {
    override suspend fun photo(address: String): ImageBitmap? = null
}
