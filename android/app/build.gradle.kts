// The APK packages the Rust library cargo-ndk produces. Gradle owns the manifest,
// the packaging and the signing; the code itself is built by cargo.
plugins {
    id("com.android.application") version "8.7.3"
}

android {
    namespace = "id.rann.vsrustium"
    compileSdk = 35
    ndkVersion = "27.1.12297006"

    defaultConfig {
        applicationId = "id.rann.vsrustium"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        // Kirin, Snapdragon and anything else modern is arm64. 32-bit is not a
        // target: the port's dependency tree (wgpu, cosmic-text) assumes 64-bit.
        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    sourceSets {
        getByName("main") {
            // cargo-ndk writes here; jniLibs picks the .so up without a copy step.
            jniLibs.srcDirs("src/main/jniLibs")
        }
    }

    buildTypes {
        getByName("debug") {
            isMinifyEnabled = false
        }
        getByName("release") {
            isMinifyEnabled = false
            // Sideloaded, not shipped through Play, so the default debug key is
            // enough until there is a real release pipeline.
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = false
            // The extension host bundle and the VS Code tree are extracted at first
            // launch, so they must be stored uncompressed and page-aligned.
            keepDebugSymbols += "**/*.so"
        }
    }
}

// `cargo-ndk` builds the Rust half. Kept as a task so `./gradlew assembleDebug`
// does the whole job in one command.
val cargoNdkBuild by tasks.registering(Exec::class) {
    workingDir = file("../native")
    commandLine(
        "cargo", "ndk",
        "-t", "arm64-v8a",
        "-o", "android/app/src/main/jniLibs",
        "build", "--release", "-p", "gpui_android",
    )
}

tasks.named("preBuild") {
    dependsOn(cargoNdkBuild)
}
