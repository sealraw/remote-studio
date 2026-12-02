import java.util.Base64
import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    namespace = "dev.remotestudio.app"
    compileSdk = 36

    defaultConfig {
        applicationId = "dev.remotestudio.app"
        minSdk = 26      // D-010
        targetSdk = 36   // D-010
        versionCode = 2
        versionName = "0.10.1" // startup-crash fix (restored super.onCreate) + crash-safe startup
    }

    signingConfigs {
        create("release") {
            // Keystore material never lives in the repo (apps/android/.gitignore).
            // CI: all four ANDROID_KEYSTORE_* env vars (GitHub Secrets); the base64
            // keystore is decoded to <gradle root>/remote-studio-release.keystore.
            // Local: apps/android/keystore.properties (git-ignored, same keys).
            val envNames = listOf(
                "ANDROID_KEYSTORE_BASE64", "ANDROID_KEYSTORE_PASSWORD",
                "ANDROID_KEY_ALIAS", "ANDROID_KEY_PASSWORD",
            )
            val env = envNames.associateWith { System.getenv(it) }
            val envSigning = env.values.all { !it.isNullOrEmpty() }
            val partialEnv = env.values.any { !it.isNullOrEmpty() } && !envSigning
            check(!partialEnv) { "Release signing: set ALL of $envNames (GitHub Secrets) or none" }
            val props = Properties().apply {
                val f = rootProject.file("keystore.properties")
                if (f.exists()) f.inputStream().use { load(it) }
            }
            if (envSigning) {
                val ks = rootProject.file("remote-studio-release.keystore")
                if (!ks.exists()) ks.writeBytes(Base64.getDecoder().decode(env.getValue("ANDROID_KEYSTORE_BASE64")))
                storeFile = ks
                storePassword = env.getValue("ANDROID_KEYSTORE_PASSWORD")
                keyAlias = env.getValue("ANDROID_KEY_ALIAS")
                keyPassword = env.getValue("ANDROID_KEY_PASSWORD")
            } else if (props.getProperty("storeFile") != null) {
                storeFile = rootProject.file(props.getProperty("storeFile"))
                storePassword = props.getProperty("storePassword")
                keyAlias = props.getProperty("keyAlias")
                keyPassword = props.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Unsigned fallback only when no signing material is configured at all.
            signingConfig = signingConfigs.getByName("release")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    buildFeatures {
        compose = true
    }

    packaging {
        jniLibs {
            // Native libs are committed per-ABI under jniLibs (from cargo ndk).
            useLegacyPackaging = false
        }
    }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2024.12.01")
    implementation(composeBom)
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
}
