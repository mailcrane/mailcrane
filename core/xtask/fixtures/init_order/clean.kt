package fixture

class Clean(
    private val settings: Settings,
) : ViewModel() {
    private var window = 0
    val state: StateFlow<Int> =
        MutableStateFlow(0).asStateFlow()
    private val prefs by lazy { settings.prefs }
    private lateinit var later: String

    init {
        val local = window + 1
        viewModelScope.launch { settings.window.collect { refresh() } }
    }

    val doubled: Int get() = window * 2
    val tripled: Int
        get() = window * 3

    private fun refresh() {
        val local = window + 1
        var other = local
        builder.apply {
            init {
                println("a DSL call named init, not a class's")
            }
            val alsoLocal = 2
        }
    }

    companion object {
        const val LIMIT = 10
    }
}

class Second {
    init {
        println("a class of its own")
    }
}

val topLevel = 1
