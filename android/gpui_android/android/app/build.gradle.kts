plugins {
    id("com.android.application") version "8.7.0"
    id("org.jetbrains.kotlin.android") version "2.0.21"
}

android {
    namespace = "dev.sonora.android"
    compileSdk = 35
    ndkVersion = "28.0.13004108"

    defaultConfig {
        applicationId = "dev.sonora.android"
        minSdk = 26          // cpal's AAudio backend needs 26; we bypass cpal but keep the floor
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0-spike"

        ndk {
            // arm64 only for now. armeabi-v7a doubles build time and no real device needs it;
            // x86_64 only matters for emulators.
            abiFilters += listOf("arm64-v8a")
        }

        externalNativeBuild {
            cmake {
                // cargo-ndk does the actual Rust build; this exists only to set the STL.
                arguments += listOf("-DANDROID_STL=c++_shared")
            }
        }
    }

    // Play requires 16 KB page alignment for native libraries on Android 15+. The NDK r28
    // toolchain defaults to it, but AGP needs to be told not to strip the alignment.
    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }

    // Fixed signing key when CI provides one (secrets SONORA_KEYSTORE_BASE64
    // etc., decoded by the workflow): every build then overwrites the last
    // install in place, keeping logins. Without it, the per-runner debug key
    // is used as before and updates need an uninstall first.
    val sonoraKeystore = System.getenv("SONORA_KEYSTORE_PATH")?.takeIf { it.isNotBlank() }
    signingConfigs {
        if (sonoraKeystore != null) {
            create("sonora") {
                storeFile = file(sonoraKeystore)
                storePassword = System.getenv("SONORA_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("SONORA_KEY_ALIAS") ?: "sonora"
                keyPassword = System.getenv("SONORA_KEY_PASSWORD")
                storeType = "PKCS12"
            }
        }
    }

    buildTypes {
        debug {
            if (sonoraKeystore != null) {
                signingConfig = signingConfigs.getByName("sonora")
            }
        }
        release {
            isMinifyEnabled = false   // Rust symbols are already stripped by cargo
            if (sonoraKeystore != null) {
                signingConfig = signingConfigs.getByName("sonora")
            }
        }
    }

    externalNativeBuild {
        cmake {
            path = file("src/main/cpp/CMakeLists.txt")
            version = "3.22.1"
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.activity:activity-ktx:1.9.3")
    // Kotlin side of rustls-platform-verifier; version must match the Rust crate.
    implementation("org.rustls:rustls-platform-verifier:0.2.0")
}

// The Rust library is produced by cargo-ndk into jniLibs, so Gradle only packages it.
// Run before assembling:
//   cargo ndk -t arm64-v8a -P 26 -o android/app/src/main/jniLibs build --release
