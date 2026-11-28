package app.mailcrane.ui.folders

import app.mailcrane.settings.AfterMoveAction
import app.mailcrane.settings.GatedAppSettings
import kotlinx.coroutines.async
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

class AfterMoveViewModelTest {
    @Test
    fun aMoveBeforeTheSettingIsReadFollowsTheStoredChoiceNotTheDefault() =
        runTest {
            // #654: on a cold start the setting started as LIST, so a move before DataStore's first value went
            // back to the list although the user chose "Next message".
            val settings = GatedAppSettings().apply { stored.afterMove.value = AfterMoveAction.NEXT }
            val vm = AfterMoveViewModel(settings)
            val action = async { vm.action() }
            runCurrent()
            assertFalse("waits for the setting", action.isCompleted)
            settings.open()
            assertEquals(AfterMoveAction.NEXT, action.await())
        }

    @Test
    fun aChangedSettingIsReadAtTheNextMove() =
        runTest {
            val settings = GatedAppSettings().apply { open() }
            val vm = AfterMoveViewModel(settings)
            assertEquals(AfterMoveAction.LIST, vm.action())
            settings.stored.afterMove.value = AfterMoveAction.PREVIOUS
            assertEquals(AfterMoveAction.PREVIOUS, vm.action())
        }
}
