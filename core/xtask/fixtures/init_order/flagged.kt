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

    private fun refresh() {
        val local = window + 1
    }
}
