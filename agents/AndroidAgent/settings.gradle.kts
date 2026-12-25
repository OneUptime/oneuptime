pluginManagement {
    val useMavenCentralMirror: Boolean =
        providers.gradleProperty("useMavenCentralMirror").map { it.toBoolean() }.getOrElse(false)

    repositories {
        google {
            content {
                includeGroupByRegex("com\\.android.*")
                includeGroupByRegex("com\\.google.*")
                includeGroupByRegex("androidx.*")
            }
        }
        /*
         * Default builds resolve directly from Maven Central and the Gradle
         * Plugin Portal. CI's tests and the release's second tries pass
         * -PuseMavenCentralMirror=true so a transient Maven Central /
         * Cloudflare failure cannot stop them: they read Google's GCS mirror
         * of Maven Central first (mavenCentral() stays last as a fallback for
         * brand-new artifacts not yet synced to the mirror).
         */
        if (useMavenCentralMirror) {
            maven {
                name = "GoogleMavenCentralMirror"
                setUrl("https://maven-central.storage-download.googleapis.com/maven2")
                mavenContent {
                    releasesOnly()
                }
            }
            gradlePluginPortal()
            mavenCentral()
        } else {
            mavenCentral()
            gradlePluginPortal()
        }
    }
}

dependencyResolutionManagement {
    val useMavenCentralMirror: Boolean =
        providers.gradleProperty("useMavenCentralMirror").map { it.toBoolean() }.getOrElse(false)

    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google {
            content {
                includeGroupByRegex("com\\.android.*")
                includeGroupByRegex("com\\.google.*")
                includeGroupByRegex("androidx.*")
            }
        }
        if (useMavenCentralMirror) {
            maven {
                name = "GoogleMavenCentralMirror"
                setUrl("https://maven-central.storage-download.googleapis.com/maven2")
                mavenContent {
                    releasesOnly()
                }
            }
        }
        mavenCentral()
    }
}

rootProject.name = "oneuptime-android-agent"
include(":app")
