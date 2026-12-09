pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "oneuptime-android-mqtt-companion"
include(":core")

// Allow running `./gradlew :core:test -PcoreOnly=true` on headless JVM-only build
// machines that do not have the Android SDK installed.
val coreOnly = providers.gradleProperty("coreOnly").orNull?.toBoolean() == true
if (!coreOnly) {
    include(":app")
}
