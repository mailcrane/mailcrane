// The QA sharer (#3070, ADR 0017): a debug-only helper app for the emulator, with its own package and UID, that
// shares a real list of content:// links to app.mailcrane.debug as another app would. It is never released: it has
// no release variant (below), F-Droid builds android/app alone, and the app does not depend on it.
plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.ktlint)
}

android {
    namespace = "app.mailcrane.qasharer"
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }

    defaultConfig {
        applicationId = "app.mailcrane.qasharer"
        minSdk = 26
        targetSdk = 37
        versionCode = 1
        versionName = "0.0.0"
    }

    // The shared debug key (ADR 0011), so CI's APK installs over the last one.
    signingConfigs {
        getByName("debug") {
            storeFile = rootProject.file("debug.keystore")
            storePassword = "android"
            keyAlias = "androiddebugkey"
            keyPassword = "android"
        }
    }

    buildTypes {
        debug {
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    dependenciesInfo {
        includeInApk = false
        includeInBundle = false
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    testOptions {
        // Robolectric reads the merged manifest (the guard and the provider) from the resources.
        unitTests.isIncludeAndroidResources = true
        unitTests.all {
            it.maxHeapSize = "1g"
            it.maxParallelForks = 1
            it.testLogging {
                events("failed")
                exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL
            }
        }
    }
}

// No release variant at all: `assembleRelease` and `bundleRelease` (release.yml runs them for the whole build) find
// no task in this project, so no release or F-Droid build can make or ship this APK.
androidComponents {
    beforeVariants(selector().withBuildType("release")) { it.enable = false }
}

ktlint {
    // The same pin as android/app (scripts/fleet/prepush checks that one).
    version.set("1.5.0")
}

dependencies {
    // Nothing at run time: the APK is the Android SDK and this module's own code. Tests only use libraries
    // android/app already tests with.
    testImplementation(libs.junit)
    testImplementation(libs.robolectric)
}
