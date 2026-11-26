package dev.remotestudio.core

import org.json.JSONArray
import org.json.JSONObject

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
    external fun vaultCreate(passphrase: String)
    external fun eventPump(): String?
    external fun profileList(): String?
    external fun profileCreate(bodyJson: String): String?
    external fun terminalConnect(profileId: String): String?
    external fun terminalInput(sessionId: String, data: String)
    external fun terminalResize(sessionId: String, cols: Int, rows: Int)
    external fun terminalScreen(sessionId: String): String?
    external fun terminalClose(sessionId: String)
    external fun terminalSessions(): String?
    external fun knownHosts(): String?
    external fun knownHostConfirm(host: String, port: Int)
    external fun knownHostForget(host: String, port: Int)

    /** Initializes the core runtime against the app-private data dir. */
    fun init(dataDir: String) {
        val handle = nativeInit(dataDir)
        check(handle != 0L) { "core init failed" }
    }

    /** Releases the runtime; sessions are DB-recoverable per design. */
    fun close() = nativeClose()

    /** Profile summary row from profileList(). */
    data class Profile(
        val id: String,
        val name: String,
        val host: String,
        val port: Int,
        val protocol: String,
        val username: String,
    )

    fun profiles(): List<Profile> {
        val raw = profileList() ?: return emptyList()
        val arr = JSONArray(raw)
        return (0 until arr.length()).map { i ->
            val o = arr.getJSONObject(i)
            Profile(
                id = o.getString("id"),
                name = o.getString("name"),
                host = o.getString("host"),
                port = o.getInt("port"),
                protocol = o.getString("protocol"),
                username = o.getString("username"),
            )
        }
    }

    /** Rendered screen snapshot from terminalScreen(). */
    data class Screen(
        val sessionId: String,
        val cols: Int,
        val rows: Int,
        val lines: List<String>,
        val cursorRow: Int,
        val cursorCol: Int,
        val scrollbackLen: Int,
        val renderedSinceLast: Long,
        val closed: Boolean,
        val exitCode: Long?,
    )

    fun screen(sessionId: String): Screen? {
        val raw = terminalScreen(sessionId) ?: return null
        val o = JSONObject(raw)
        val lines = JSONArray(o.getJSONArray("lines"))
        return Screen(
            sessionId = o.getString("session_id"),
            cols = o.getInt("cols"),
            rows = o.getInt("rows"),
            lines = (0 until lines.length()).map { lines.getString(it) },
            cursorRow = o.getInt("cursor_row"),
            cursorCol = o.getInt("cursor_col"),
            scrollbackLen = o.getInt("scrollback_len"),
            renderedSinceLast = o.getLong("rendered_since_last"),
            closed = o.getBoolean("closed"),
            exitCode = if (o.isNull("exit_code")) null else o.getLong("exit_code"),
        )
    }

    /** Known-host trust row from knownHosts(). */
    data class TrustRow(
        val host: String,
        val port: Int,
        val keyType: String,
        val fingerprint: String,
        val firstSeenAt: Long,
        val confirmedAt: Long?,
    ) {
        val confirmed: Boolean get() = confirmedAt != null
    }

    /** All known-host trust rows (newest first; no key blobs). */
    fun knownHostRows(): List<TrustRow> {
        val raw = knownHosts() ?: return emptyList()
        val arr = JSONArray(raw)
        return (0 until arr.length()).map { i ->
            val o = arr.getJSONObject(i)
            TrustRow(
                host = o.getString("host"),
                port = o.getInt("port"),
                keyType = o.getString("key_type"),
                fingerprint = o.getString("fingerprint"),
                firstSeenAt = o.getLong("first_seen_at"),
                confirmedAt = if (o.isNull("confirmed_at")) null else o.getLong("confirmed_at"),
            )
        }
    }
}
