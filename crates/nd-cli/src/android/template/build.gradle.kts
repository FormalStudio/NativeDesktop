plugins {
    id("com.android.application") version "8.7.3"
}

android {
    namespace = "{{id}}"
    compileSdk = 35

    defaultConfig {
        applicationId = "{{id}}"
        minSdk = 26
        targetSdk = 35
        versionCode = {{version_code}}
        versionName = "{{version}}"
    }

    // `nd run --android --release` installs straight away, so release is signed with the debug key.
    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName("debug")
        }
    }
}
