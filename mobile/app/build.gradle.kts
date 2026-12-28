plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "ru.freodesk.mobile"
    compileSdk = 34

    defaultConfig {
        applicationId = "ru.freodesk.mobile"
        minSdk = 24
        targetSdk = 34
        versionCode = 13
        versionName = "0.5.0"
        ndk {
            abiFilters += listOf("arm64-v8a", "armeabi-v7a")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Подпись отладочным ключом, чтобы .apk сразу устанавливался.
            signingConfig = signingConfigs.getByName("debug")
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
        buildConfig = false
    }
}

dependencies {
    // Никаких внешних библиотек: только стандартный Android SDK и Kotlin.
}
