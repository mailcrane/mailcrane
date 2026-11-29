package fixture

class Flagged(
    private val settings: Settings,
) : ViewModel() {
    private val above = MutableStateFlow(0)

    init {
        viewModelScope.launch { settings.window.collect { refresh() } }
    }

    private var window = 0 // flagged
    val state: StateFlow<Int> = // flagged
        above.asStateFlow()
    private val prefs by lazy { settings.prefs } // flagged
    internal override val count = 3 // flagged
    @Volatile private var done = false // flagged

    companion object {
        init {
            println("an init of its own")
        }

        const val LIMIT = 10
    }

    private var afterCompanion = 0 // flagged

    private fun refresh() {
        val local = window + 1
    }
}
