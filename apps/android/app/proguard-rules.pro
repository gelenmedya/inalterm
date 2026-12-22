# JNA and UniFFI's generated bindings look their classes up by name
-keep class com.sun.jna.** { *; }
-keep class uniffi.** { *; }
-keep class com.inalterm.remote.NativeWindow { *; }
-dontwarn java.awt.**
