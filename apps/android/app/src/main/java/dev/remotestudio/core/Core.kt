package dev.remotestudio.core

/**
 * Kotlin surface over the Rust core (libremote_studio_core.so).
 * Pure orchestration boundary: no business logic here (docs/01-architecture/android-integration.md).
 */
object Core {
    init {
        System.loadLibrary("remote_studio_core")
    }

    /** Thrown by JNI when a core call fails; message carries the AppError text. */
    class CoreException(message: String) : Exception(message)

    private external fun nativeInit(dataDir: String): Long
    private external fun nativeClose()

    external fun coreVersion(): String
    external fun settingsGet(id: String): String?
    external fun settingsSet(id: String, valueJson: String)
    external fun vaultStatus(): Int
    external fun vaultUnlock(passphrase: String)
    external fun eventPump(): String?

    /** Initializes the core runtime against the app-private data dir. */
    fun init(dataDir: String) {
        val handle = nativeInit(dataDir)
        check(handle != 0L) { "core init failed" }
    }

    /** Releases the runtime; sessions are DB-recoverable per design. */
    fun close() = nativeClose()
}
