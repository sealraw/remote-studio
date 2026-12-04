package dev.remotestudio.core

import org.json.JSONArray
import org.json.JSONObject

/**
 * Kotlin surface over the Rust core (libremote_studio_core.so).
 * Pure orchestration boundary: no business logic here (docs/01-architecture/android-integration.md).
 */
/** Thrown by the JNI bridge when a core call fails; message carries the
 *  Rust AppError text. TOP-LEVEL on purpose: the Rust side throws by JVM
 *  name `dev/remotestudio/core/CoreException`, which only resolves for a
 *  top-level class (nested would be `Core$CoreException`). */
class CoreException(message: String) : Exception(message)

object Core {
    // v0.10.1: load is diagnostic-only here; first real use is Core.init()
    // in MainActivity.onCreate, which reports failures to the startup
    // error screen (StartupGuard) instead of crashing the process.
    init {
        runCatching { System.loadLibrary("remote_studio_core") }
            .onSuccess { libraryLoaded = true }
    }

    /** False when the object initializer's load failed (startup error
     *  screen reads this; Core.init fails fast instead of a raw JNI error). */
    @Volatile
    var libraryLoaded: Boolean = false
        private set

    /** v0.10.5: set by MainActivity AFTER StartupGuard reports core init
     *  success. Compose gates every vaultStatus() read on it — reading the
     *  runtime slot before init finished is the -1 race this release
     *  diagnoses. */
    @Volatile
    var initCalled: Boolean = false

    /** null = success; non-null = error text ("core already initialized"
     *  is the retry-sentinel = success). Never throws. */
    private external fun nativeInit(dataDir: String): String?

    external fun coreVersion(): String
    external fun settingsGet(id: String): String?
    external fun settingsSet(id: String, valueJson: String)
    external fun vaultStatus(): Int

    /** v0.10.5 canary: proves this exact .so's JNI is reachable. */
    external fun jniCanary(): Int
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

    // P3-05: SFTP file browser + transfer surface.
    external fun sftpOpen(profileId: String)
    external fun sftpList(profileId: String, path: String, showHidden: Boolean): String?
    external fun sftpMkdir(profileId: String, path: String)
    external fun sftpDelete(profileId: String, path: String)
    external fun sftpRename(profileId: String, from: String, to: String)
    external fun sftpChmod(profileId: String, path: String, modeOctal: Int)
    external fun sftpEnqueueTransfer(
        profileId: String,
        direction: String,
        remotePath: String,
        localPath: String,
        overwrite: String,
        resume: Boolean,
    ): String?
    external fun sftpCancelTransfer(profileId: String, transferId: String)

    // VNC viewer surface (P4-05)
    external fun vncConnect(profileId: String): String?
    external fun vncFrame(sessionId: String): ByteArray?
    external fun vncSize(sessionId: String): String?
    external fun vncPointer(sessionId: String, buttonMask: Int, x: Int, y: Int)
    external fun vncKey(sessionId: String, down: Boolean, keysym: Int)
    external fun vncCut(sessionId: String, text: String)
    external fun vncClose(sessionId: String)
    external fun vncSessions(): String?

    // RDP viewer surface (P5-03)
    external fun rdpConnect(profileId: String): String?
    external fun rdpFrame(sessionId: String): ByteArray?
    external fun rdpSize(sessionId: String): String?
    external fun rdpPointer(sessionId: String, buttonMask: Int, x: Int, y: Int)
    external fun rdpKey(sessionId: String, keycode: Int, down: Boolean)
    external fun rdpCut(sessionId: String, text: String)
    external fun rdpClipSet(sessionId: String, text: String)
    external fun rdpClipGet(sessionId: String, timeoutMs: Long): String?
    external fun rdpClose(sessionId: String)
    external fun rdpSessions(): String?

    // Tunnel rules + one-shot open/close (P6-02)
    external fun tunnelRules(profileId: String): String?
    external fun tunnelRuleSave(bodyJson: String): String?
    external fun tunnelRuleDelete(id: Long)
    external fun tunnelOpen(profileId: String): String?
    external fun tunnelCloseAll()

    // Net diagnostics (P6-03/M17)
    external fun netPing(host: String, count: Int, timeoutMs: Long): String?
    external fun netTrace(host: String, maxHops: Int, timeoutMs: Long): String?
    external fun netMdns(serviceType: String, collectMs: Long): String?
    external fun netScan(host: String, fromPort: Int, toPort: Int, timeoutMs: Long): String?
    external fun netDns(name: String): String?
    external fun netTls(host: String, port: Int, optsJson: String): String?

    // Monitoring (P7-01)
    external fun monitorPoll(profileId: String): String?

    // Process viewer (P7-02)
    external fun monitorProcesses(profileId: String): String?
    external fun monitorKill(profileId: String, pid: Int)
    // Automation snippets (P7-03)
    external fun automationSnippets(): String?
    external fun automationSnippetSave(json: String): String?
    external fun automationSnippetDelete(id: String)
    external fun automationRun(profileId: String, snippetId: String, varsJson: String, confirmDangerous: Boolean): String?
    external fun automationHistory(limit: Int): String?
    // Scheduled tasks (P7-04)
    external fun automationTasks(): String?
    external fun automationTaskSave(json: String): String?
    external fun automationTaskDelete(id: String)
    // Settings Center (P8-01)
    external fun settingsAll(): String?
    external fun settingsSearch(query: String): String?
    external fun settingsFavoriteToggle(id: String): Boolean
    external fun settingsFavorites(): String?
    external fun settingsRecent(limit: Int): String?
    external fun settingsResetCategory(prefix: String): Int
    external fun settingsExport(): String?
    external fun settingsImport(json: String): Int
    // Diagnostics (P8-02)
    external fun diagnosticsLogs(filterJson: String?, limit: Int): String?
    external fun diagnosticsClear(): Int

    // Vault auto-lock (P8-05): explicit lock from the UI; the Rust timer
    // (`security.lock.auto_lock_s`) locks on its own. Activity resets the
    // timer's idle deadline (UI touches secrets, or app foreground beats).
    external fun vaultLock()
    external fun noteVaultActivity()
    // Remote text editor (P8-06): open downloads the file (rejecting
    // anything over `editor.max_bytes`); save uploads with a conflict
    // action — "overwrite" | "redownload" | "cancel".
    external fun sftpEditOpen(profileId: String, path: String): String?
    external fun sftpEditSave(profileId: String, content: String, conflict: String): String?

    /** Initializes the core runtime against the app-private data dir.
     *  v0.10.3 contract: nativeInit RETURNS the error text instead of
     *  throwing — a pending JNI exception at return made every fallback
     *  read fail (JNI calls are restricted while an exception is pending),
     *  which is how real messages got replaced by the generic
     *  "core init failed". "core already initialized" after recreate()
     *  (startup error-screen Retry) is success, not failure. */
    fun init(dataDir: String) {
        println("RS: Core.init start dir=$dataDir libraryLoaded=$libraryLoaded")
        val result = nativeInit(dataDir)
        println("RS: Core.init nativeInit returned=${result ?: "null (success)"}")
        when (result) {
            null -> Unit
            "core already initialized" -> Unit
            else -> throw CoreException(result)
        }
    }

    /** Last Rust-side error message (cleared by nativeInit and on read). */
    private external fun nativeLastError(): String?

    /** v0.10.5 diagnostic accessor for the error screen. Contract: returns
     *  (and clears) the last Rust-side throw message; null when none is
     *  pending. */
    fun lastError(): String? = nativeLastError()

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

    /** Directory entry from sftpList(). */
    data class Entry(
        val name: String,
        val path: String,
        val kind: String,
        val size: Long,
        val perms: String,
        val owner: String?,
        val group: String?,
        val mtime: Long?,
        val symlinkTarget: String?,
    )

    /** Lists a remote directory (hidden files only when requested). */
    fun sftpEntries(profileId: String, path: String, showHidden: Boolean = false): List<Entry> {
        val raw = sftpList(profileId, path, showHidden) ?: return emptyList()
        val arr = JSONArray(raw)
        return (0 until arr.length()).map { i ->
            val o = arr.getJSONObject(i)
            Entry(
                name = o.getString("name"),
                path = o.getString("path"),
                kind = o.getString("kind"),
                size = o.getLong("size"),
                perms = o.getString("perms"),
                owner = if (o.isNull("owner")) null else o.getString("owner"),
                group = if (o.isNull("group")) null else o.getString("group"),
                mtime = if (o.isNull("mtime")) null else o.getLong("mtime"),
                symlinkTarget = if (o.isNull("symlinkTarget")) null else o.getString("symlinkTarget"),
            )
        }
    }

    /** Enqueues a transfer ("upload"/"download"); returns its id. */
    fun sftpTransfer(
        profileId: String,
        direction: String,
        remotePath: String,
        localPath: String,
        overwrite: String = "refuse",
        resume: Boolean = false,
    ): String {
        val raw = sftpEnqueueTransfer(profileId, direction, remotePath, localPath, overwrite, resume)
            ?: throw CoreException("sftpEnqueueTransfer failed")
        return JSONObject(raw).getString("id")
    }

    // Monitoring (P7-01): provenance-tagged snapshot parsing.
    /** Provenance-tagged metric: value + how it was obtained. */
    data class Metric(val v: Double, val prov: String)

    /** One filesystem row from `df`. */
    data class DiskRow(
        val fs: String,
        val totalKib: Long,
        val usedKib: Long,
        val freeKib: Long,
        val capacityPct: Double,
        val mount: String,
        val prov: String,
    )

    /** Provenance-honest composite snapshot from monitorPoll(). */
    data class MonitorSnapshot(
        val cpuPct: Metric?,
        val load1: Metric?,
        val memUsedPct: Metric?,
        val netRxBps: Metric?,
        val disks: List<DiskRow>,
        val ageMs: Long,
    )

    private fun metric(o: JSONObject?): Metric? =
        o?.takeIf { it.has("v") && !it.isNull("v") }
            ?.let { Metric(it.getDouble("v"), it.getString("prov")) }

    fun parseMonitorSnapshot(raw: String): MonitorSnapshot {
        val o = JSONObject(raw)
        val disks = o.getJSONArray("disks")
        return MonitorSnapshot(
            cpuPct = metric(o.optJSONObject("cpuPct")),
            load1 = metric(o.optJSONObject("load1")),
            memUsedPct = metric(o.optJSONObject("memUsedPct")),
            netRxBps = metric(o.optJSONObject("netRxBps")),
            disks = (0 until disks.length()).map { i ->
                val d = disks.getJSONObject(i)
                DiskRow(
                    fs = d.getString("fs"),
                    totalKib = d.getLong("totalKib"),
                    usedKib = d.getLong("usedKib"),
                    freeKib = d.getLong("freeKib"),
                    capacityPct = d.getDouble("capacityPct"),
                    mount = d.getString("mount"),
                    prov = d.getString("prov"),
                )
            },
            ageMs = o.getLong("ageMs"),
        )
    }

    /** One row of the remote process table (monitorProcesses). */
    data class ProcRow(
        val pid: Long,
        val ppid: Long,
        val user: String,
        val cpuPct: Double,
        val memPct: Double,
        val comm: String,
        val prov: String,
    )

    fun parseMonitorProcesses(raw: String): List<ProcRow> {
        val arr = JSONArray(raw)
        return (0 until arr.length()).map { i ->
            val p = arr.getJSONObject(i)
            ProcRow(
                pid = p.getLong("pid"),
                ppid = p.getLong("ppid"),
                user = p.getString("user"),
                cpuPct = p.getDouble("cpuPct"),
                memPct = p.getDouble("memPct"),
                comm = p.getString("comm"),
                prov = p.getString("prov"),
            )
        }
    }
    // --- Automation snippets (P7-03) -------------------------------------
    /** One automation snippet row (automationSnippets). */
    data class SnippetRow(
        val id: String?,
        val name: String,
        val command: String,
        val variables: List<String>,
        val tags: List<String>,
        val dangerous: Boolean,
        val createdAtMs: Long,
        val updatedAtMs: Long,
    )

    fun parseAutomationSnippets(raw: String): List<SnippetRow> {
        val arr = JSONArray(raw)
        return (0 until arr.length()).map { i ->
            val s = arr.getJSONObject(i)
            SnippetRow(
                id = if (s.isNull("id")) null else s.getString("id"),
                name = s.getString("name"),
                command = s.getString("command"),
                variables = s.strList("variables"),
                tags = s.strList("tags"),
                dangerous = s.getBoolean("dangerous"),
                createdAtMs = s.getLong("createdAtMs"),
                updatedAtMs = s.getLong("updatedAtMs"),
            )
        }
    }

    /** One automation history row (automationHistory). */
    data class RunRowK(
        val id: Long,
        val snippetId: String?,
        val profileId: String,
        val startedAtS: Long,
        val finishedAtS: Long?,
        val exitCode: Int?,
        val output: String,
        val truncated: Boolean,
        val outcome: String,
    )

    fun parseAutomationHistory(raw: String): List<RunRowK> {
        val arr = JSONArray(raw)
        return (0 until arr.length()).map { i ->
            val r = arr.getJSONObject(i)
            RunRowK(
                id = r.getLong("id"),
                snippetId = if (r.isNull("snippetId")) null else r.getString("snippetId"),
                profileId = r.getString("profileId"),
                startedAtS = r.getLong("startedAtS"),
                finishedAtS = if (r.isNull("finishedAtS")) null else r.getLong("finishedAtS"),
                exitCode = if (r.isNull("exitCode")) null else r.getInt("exitCode"),
                output = r.getString("output"),
                truncated = r.getBoolean("truncated"),
                outcome = r.getString("outcome"),
            )
        }
    }

    /** One scheduled task row (automationTasks). */
    data class TaskRow(
        val id: String?,
        val snippetId: String,
        val profileId: String,
        val intervalS: Long,
        val enabled: Boolean,
        val allowScheduledDangerous: Boolean,
        val lastRunAtS: Long?,
        val nextRunAtS: Long,
    )

    fun parseAutomationTasks(raw: String): List<TaskRow> {
        val arr = JSONArray(raw)
        return (0 until arr.length()).map { i ->
            val t = arr.getJSONObject(i)
            TaskRow(
                id = if (t.isNull("id")) null else t.getString("id"),
                snippetId = t.getString("snippetId"),
                profileId = t.getString("profileId"),
                intervalS = t.getLong("intervalS"),
                enabled = t.getBoolean("enabled"),
                allowScheduledDangerous = t.getBoolean("allowScheduledDangerous"),
                lastRunAtS = if (t.isNull("lastRunAtS")) null else t.getLong("lastRunAtS"),
                nextRunAtS = t.getLong("nextRunAtS"),
            )
        }
    }

    /** One tagged settings value: `{"t":"int","v":14}` etc. */
    data class SettingValue(val t: String, val v: Any?) {
        val asInt: Int? get() = (v as? Number)?.toInt()
        val asLong: Long? get() = (v as? Number)?.toLong()
        val asDouble: Double? get() = (v as? Number)?.toDouble()
        val asString: String? get() = v as? String
        val asBoolean: Boolean? get() = v as? Boolean
    }

    /** One Settings Center row (settingsAll / settingsSearch). */
    data class SettingsRow(
        val id: String,
        val valueType: String,
        val default: SettingValue,
        val rangeMin: Double?,
        val rangeMax: Double?,
        val enumVariants: List<String>?,
        val scopes: List<String>,
        val description: String,
        val keywords: List<String>,
        val applies: String,
        val value: SettingValue,
        val favorite: Boolean,
        val changedAtMs: Long?,
    ) {
        /** `terminal.font.size` → category `terminal`. */
        val category: String get() = id.substringBefore('.')
    }

    private fun parseSettingValue(o: JSONObject, key: String): SettingValue {
        val sv = o.getJSONObject(key)
        return SettingValue(
            t = sv.getString("t"),
            v = when (sv.getString("t")) {
                "int" -> sv.getLong("v")
                "float" -> sv.getDouble("v")
                "bool" -> sv.getBoolean("v")
                "duration", "bytes" -> sv.getLong("v")
                else -> if (sv.isNull("v")) null else sv.get("v")
            },
        )
    }
    private fun parseSettingsRow(o: JSONObject): SettingsRow {
        val range = if (o.isNull("range")) null else o.getJSONObject("range")
        val variants = o.optJSONArray("enumVariants")
        return SettingsRow(
            id = o.getString("id"),
            valueType = o.getString("valueType"),
            default = parseSettingValue(o, "default"),
            rangeMin = if (o.isNull("range")) null else range?.getDouble("min"),
            rangeMax = if (o.isNull("range")) null else range?.getDouble("max"),
            enumVariants = variants?.let { a -> (0 until a.length()).map { a.getString(it) } },
            scopes = o.strList("scopes"),
            description = o.getString("description"),
            keywords = o.strList("keywords"),
            applies = o.getString("applies"),
            value = parseSettingValue(o, "value"),
            favorite = o.getBoolean("favorite"),
            changedAtMs = if (o.isNull("changedAtMs")) null else o.getLong("changedAtMs"),
        )
    }

    /** Typed effective value for one setting id (null = none/error). */
    fun settingsStoredValue(id: String): SettingValue? {
        val raw = settingsGet(id) ?: return null
        val o = JSONObject(raw)
        val sv = o.optJSONObject("value") ?: return null
        return SettingValue(sv.getString("t"), sv.opt("v"))
    }

    /** All setting rows, registry order. */
    fun settingsRows(): List<SettingsRow> {
        val raw = settingsAll() ?: return emptyList()
        val arr = JSONArray(raw)
        return (0 until arr.length()).map { i -> parseSettingsRow(arr.getJSONObject(i)) }
    }

    /** Ranked rows for a search query (id prefix > substring > keyword > description). */
    fun settingsSearchRows(query: String): List<SettingsRow> {
        val raw = settingsSearch(query) ?: return emptyList()
        val arr = JSONArray(raw)
        return (0 until arr.length()).map { i -> parseSettingsRow(arr.getJSONObject(i)) }
    }

    /** Toggles favorite; returns the new state. */
    fun settingsFavoriteToggleState(id: String): Boolean = settingsFavoriteToggle(id)

    /** Favorited ids, sorted. */
    fun settingsFavoriteIds(): List<String> {
        val raw = settingsFavorites() ?: return emptyList()
        val arr = JSONArray(raw)
        return (0 until arr.length()).map { arr.getString(it) }
    }

    /** Recently changed ids, newest first. */
    fun settingsRecentIds(limit: Int = 10): List<String> {
        val raw = settingsRecent(limit) ?: return emptyList()
        val arr = JSONArray(raw)
        return (0 until arr.length()).map { arr.getString(it) }
    }

    /** One persisted diagnostics row (P8-02). */
    data class DiagnosticRow(
        val id: Long,
        val tsMs: Long,
        val category: String,
        val code: String,
        val message: String,
        val profileId: String?,
        val sessionId: Long?,
    )

    /** Persisted error log, newest first. [filterJson] maps LogFilter (nulls = wildcard). */
    fun diagnosticsLogRows(filterJson: String? = null, limit: Int = 200): List<DiagnosticRow> {
        val raw = diagnosticsLogs(filterJson, limit) ?: return emptyList()
        val arr = JSONArray(raw)
        return (0 until arr.length()).map { i ->
            val o = arr.getJSONObject(i)
            DiagnosticRow(
                id = o.getLong("id"),
                tsMs = o.getLong("ts_ms"),
                category = o.getString("category"),
                code = o.getString("code"),
                message = o.getString("message"),
                profileId = if (o.isNull("profile_id")) null else o.getString("profile_id"),
                sessionId = if (o.isNull("session_id")) null else o.getLong("session_id"),
            )
        }
    }

    /** Deletes all diagnostics rows; returns count removed. */
    fun diagnosticsClearCount(): Int = diagnosticsClear()

    private fun JSONObject.strList(key: String): List<String> {
        val a = optJSONArray(key) ?: return emptyList()
        return (0 until a.length()).mapNotNull { a.optString(it).takeIf { v -> v.isNotEmpty() } }
    }
}
