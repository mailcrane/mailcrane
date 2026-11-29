# R8 rules for release builds (#769). Debug builds aren't shrunk.
#
# R8 mistakes show only at runtime, so every change here needs QA's release
# smoke test on the emulator: sign in, sync, open a message, send, notifications.
#
# Libraries bring their own rules (AndroidX, Compose, Hilt, WorkManager, which
# keeps Worker class names: work saved by an older build refers to them by
# name). What's left is what reaches our code by reflection or from native code.

# JNA: UniFFI's generated bindings call the Rust core through JNA, which looks up
# classes, fields and callback methods by name, partly from native code.
-keep class com.sun.jna.** { *; }
-keepclassmembers class * extends com.sun.jna.** { public *; }
-dontwarn java.awt.**
-dontwarn com.sun.jna.**

# The UniFFI-generated bindings (uniffi.toml: package app.mailcrane.core). JNA
# reads their Structure fields and Callback interfaces by name, and the Rust side
# calls back into them, so nothing in this package may be renamed or removed.
-keep class app.mailcrane.core.** { *; }
