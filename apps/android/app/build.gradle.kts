import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

val repoRoot = rootDir.resolve("../..").canonicalFile
val rustJni = layout.buildDirectory.dir("rust/jniLibs")
val uniffiKotlin = layout.buildDirectory.dir("generated/uniffi/kotlin")
// -PrustAbis=x86_64 builds the core for the emulator only (a quicker loop); the default is both phone ABIs
val abis = (project.findProperty("rustAbis") as String? ?: "arm64-v8a,x86_64").split(",")

android {
    namespace = "com.inalterm.remote"
    compileSdk = 35
    ndkVersion = "27.1.12297006"

    defaultConfig {
        applicationId = "com.inalterm.remote"
        minSdk = 29
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += abis }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = signingConfigs.getByName("debug")
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    buildFeatures { compose = true; buildConfig = true }
    sourceSets["main"].jniLibs.srcDir(rustJni)
    sourceSets["main"].java.srcDir(uniffiKotlin)
    packaging { jniLibs { useLegacyPackaging = false } }
}

// The Rust core (crates/inal-mobile) for each ABI with cargo-ndk, then its Kotlin bindings with UniFFI. A cdylib is
// asked for on the command line (the crate's own types stay lib + staticlib, which iOS wants). Symbols are kept
// (strip = debuginfo) so UniFFI can read its metadata; AGP strips the packaged library.
val sdkDir: String = run {
    val props = Properties()
    rootDir.resolve("local.properties").takeIf { it.exists() }?.reader()?.use { props.load(it) }
    props.getProperty("sdk.dir") ?: System.getenv("ANDROID_HOME") ?: System.getenv("ANDROID_SDK_ROOT")
        ?: (System.getenv("LOCALAPPDATA")?.let { "$it/Android/Sdk" } ?: "")
}
val ndkDir = "$sdkDir/ndk/27.1.12297006"

val buildRustCore by tasks.registering(Exec::class) {
    group = "rust"
    workingDir = repoRoot
    environment("ANDROID_HOME", sdkDir)
    environment("ANDROID_NDK_HOME", ndkDir)
    environment("CARGO_PROFILE_RELEASE_STRIP", "debuginfo")
    val args = mutableListOf("cargo", "ndk", "--platform", "29")
    abis.forEach { args += listOf("-t", it) }
    args += listOf("rustc", "-p", "inal-mobile", "--lib", "--release", "--crate-type", "cdylib")
    commandLine(args)
    inputs.files(fileTree("$repoRoot/crates/inal-mobile"), fileTree("$repoRoot/crates/inal-remote/src"), fileTree("$repoRoot/crates/inal-vt/src"))
    outputs.dir(rustJni)
    // (only the core's own library goes into the app; cargo-ndk's -o would also copy the iroh crates' stray .so files)
    doLast {
        val triples = mapOf("arm64-v8a" to "aarch64-linux-android", "x86_64" to "x86_64-linux-android")
        abis.forEach { abi ->
            val dir = rustJni.get().asFile.resolve(abi).apply { mkdirs() }
            val out = dir.resolve("libinal_mobile.so")
            repoRoot.resolve("target/${triples.getValue(abi)}/release/libinal_mobile.so").copyTo(out, overwrite = true)
            // the packaged copy loses its symbols (the build's own copy keeps them for UniFFI)
            val strip = File(ndkDir, "toolchains/llvm/prebuilt").listFiles()?.firstOrNull()?.resolve("bin")
                ?.listFiles { f -> f.nameWithoutExtension == "llvm-strip" }?.firstOrNull()
            if (strip != null) ProcessBuilder(strip.path, "--strip-unneeded", out.path).inheritIO().start().waitFor()
        }
    }
}

val generateBindings by tasks.registering(Exec::class) {
    group = "rust"
    dependsOn(buildRustCore)
    inputs.files(buildRustCore)
    inputs.file("$repoRoot/crates/inal-mobile/uniffi.toml")
    workingDir = repoRoot
    val out = uniffiKotlin.get().asFile
    doFirst { out.deleteRecursively(); out.mkdirs() }
    commandLine(
        "cargo", "run", "-q", "-p", "inal-mobile", "--features", "bindgen", "--bin", "uniffi-bindgen", "--",
        "generate", "--library", "$repoRoot/target/${if ("x86_64" in abis) "x86_64" else "aarch64"}-linux-android/release/libinal_mobile.so",
        "--language", "kotlin", "--out-dir", out.absolutePath, "--no-format",
    )
    outputs.dir(out)
}

tasks.named("preBuild") { dependsOn(generateBindings) }

dependencies {
    val compose = platform("androidx.compose:compose-bom:2024.12.01")
    implementation(compose)
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-core")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")
    implementation("androidx.lifecycle:lifecycle-process:2.8.7")
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
    // UniFFI's Kotlin bindings call the core through JNA
    implementation("net.java.dev.jna:jna:5.14.0@aar")
    // QR scanning: CameraX frames decoded by ZXing's core (about 0.5 MB, against ML Kit's 2+ MB per ABI)
    val camerax = "1.4.1"
    implementation("androidx.camera:camera-core:$camerax")
    implementation("androidx.camera:camera-camera2:$camerax")
    implementation("androidx.camera:camera-lifecycle:$camerax")
    implementation("androidx.camera:camera-view:$camerax")
    implementation("com.google.zxing:core:3.5.3")
}
