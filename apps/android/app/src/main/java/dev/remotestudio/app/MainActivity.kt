package dev.remotestudio.app

import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.clickable
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.remotestudio.core.Core
import androidx.compose.runtime.rememberCoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Phase-2 app shell (P2-04): vault lifecycle, password-auth profile CRUD,
 * and real PTY terminals with session tabs, all through the Rust core.
 * Every screen talks to the core; there is no fake data anywhere.
 */
class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // v0.10.1 crash-safe startup: guard every step that can kill the
        // process before the first frame. A failure shows the on-screen
        // report (files/crash.log on-device) instead of the system
        // "telah berhenti" dialog, so the user can screenshot the cause.
        val started = StartupGuard.run(
            this,
            "load native core" to {
                check(Core.libraryLoaded) { "libremote_studio_core.so failed to load (ABI/device?)" }
            },
            "core init (db migrate + vault)" to {
                Core.init(filesDir.absolutePath)
            },
            "notification channel" to { createMonitorChannel() },
            "notification permission" to {
                if (android.os.Build.VERSION.SDK_INT >= 33) {
                    requestPermissions(arrayOf(android.Manifest.permission.POST_NOTIFICATIONS), 1)
                }
            },
        )
        setContent {
            if (!started) {
                StartupGuard.StartupErrorScreen(onRetry = { recreate() })
            } else {
                // v0.10.5: StartupGuard.run() returned true — record it so
                // AppRoot's vaultStatus() reads are gated on init success.
                // Reading the runtime slot before init finished is exactly
                // the -1 race this release diagnoses.
                Core.initCalled = true
                AppTheme {
                    AppRoot()
                }
            }
        }
    }

    override fun onStop() {
        super.onStop()
        // P8-05: `security.lock.auto_lock_s` owns the idle timer in Rust;
        // backgrounding counts as vault activity boundary. No forced lock
        // here — the setting defines the policy.
        StartupGuard.safe("onStop noteVaultActivity") { Core.noteVaultActivity() }
    }

    override fun onUserInteraction() {
        super.onUserInteraction()
        StartupGuard.safe("onUserInteraction noteVaultActivity") { Core.noteVaultActivity() }
    }
    // v0.10.4: the core runtime lives for the whole PROCESS, never closed
    // from the activity lifecycle. Closing in onDestroy broke recreate():
    // the NEW activity runs onCreate→init→compose BEFORE the old one's
    // onDestroy, so the close emptied the runtime slot under the new
    // instance (on-device v0.10.3: AppRoot rendered, then vaultStatus()
    // returned -1 → blank screen). The OS owns process teardown; sessions
    // are DB-recoverable per design.
}

/// P8-05 `general.theme` consumer: `system|light|dark` selects the
/// Material3 color scheme (system = follow OS dark theme).
@Composable
private fun AppTheme(content: @Composable () -> Unit) {
    val dark = when (
        runCatching {
            Core.settingsStoredValue("general.theme")?.asString ?: "system"
        }.getOrDefault("system")
    ) {
        "dark" -> true
        "light" -> false
        else -> androidx.compose.foundation.isSystemInDarkTheme()
    }
    androidx.compose.material3.MaterialTheme(
        colorScheme = if (dark) {
            androidx.compose.material3.darkColorScheme()
        } else {
            androidx.compose.material3.lightColorScheme()
        },
        content = content,
    )
}


/// P8-05 `security.clipboard.auto_clear_s` consumer: sets the clip, then
/// schedules a clear after N seconds (0 = off; clear replaces the clip with
/// an empty one). One pending clear at a time — a fresh set cancels the
/// previous timer.
private object ClipboardAutoClear {
    private var pending: kotlinx.coroutines.Job? = null

    fun set(context: android.content.Context, label: String, text: String) {
        val cm = context.getSystemService(android.content.Context.CLIPBOARD_SERVICE)
            as android.content.ClipboardManager
        cm.setPrimaryClip(android.content.ClipData.newPlainText(label, text))
        pending?.cancel()
        val secs = runCatching {
            Core.settingsStoredValue("security.clipboard.auto_clear_s")?.asInt ?: 60
        }.getOrDefault(60)
        if (secs <= 0) return
        pending = kotlinx.coroutines.GlobalScope.launch(kotlinx.coroutines.Dispatchers.Main) {
            kotlinx.coroutines.delay(secs * 1000L)
            cm.setPrimaryClip(android.content.ClipData.newPlainText("", ""))
        }
    }
}

/// P7-05: turns core `Monitor` events into system notifications.
///
/// Wire format from the Rust eventPump: `[
///   {"type":"Monitor","payload":{"kind":"AlertOpened","data":{
///     "profile_id":"..","metric":"cpu|mem|disk:<mount>",
///     "value_pct":96.5,"threshold_pct":90.0}}}, ...]`
/// AlertOpened posts (id = stable hash of profile+metric), AlertClosed
/// cancels the same id — an open alert is never duplicated and always
/// cleared when it recovers.
private object MonitorAlerts {
    const val CHANNEL_ID = "monitoring"

    fun handleBatch(json: String, ctx: android.content.Context) {
        val arr = runCatching {
            org.json.JSONArray(json)
        }.getOrNull() ?: return
        for (i in 0 until arr.length()) {
            val ev = arr.optJSONObject(i) ?: continue
            val payload = ev.optJSONObject("payload") ?: continue
            when (ev.optString("type")) {
                "Monitor" -> handleMonitor(payload, ctx)
                "Transfer" -> handleTransfer(payload, ctx)
            }
        }
    }

    /** P8-05 `notifications.transfers` consumer: a system notification on
     *  terminal transfer states (Finished) when the setting is on. */
    private fun handleTransfer(payload: org.json.JSONObject, ctx: android.content.Context) {
        if (payload.optString("kind") != "Finished") return
        if (!runCatching {
                Core.settingsStoredValue("notifications.transfers")?.asBoolean ?: true
            }.getOrDefault(true)
        ) return
        val data = payload.optJSONObject("data") ?: return
        val transferId = data.optString("transfer_id")
        val title = when (data.optString("outcome")) {
            "done" -> "Transfer finished"
            "failed" -> "Transfer failed"
            else -> "Transfer cancelled"
        }
        val message = data.optString("message", "").ifEmpty { transferId }
        notify(ctx, transferId.hashCode(), title, message)
    }

    private fun handleMonitor(payload: org.json.JSONObject, ctx: android.content.Context) {
        val kind = payload.optString("kind")
        val data = payload.optJSONObject("data") ?: return
        val profileId = data.optString("profile_id")
        val metric = data.optString("metric")
        val value = data.optDouble("value_pct", 0.0)
        val threshold = data.optDouble("threshold_pct", 0.0)
        val id = "$profileId|$metric".hashCode()
        when (kind) {
            "AlertOpened" -> notify(
                ctx,
                id,
                "Resource alert: ${metricLabel(metric)}",
                "${metricLabel(metric)} at ${value.toInt()}% (threshold ${threshold.toInt()}%) on $profileId",
            )
            "AlertClosed" -> cancel(ctx, id)
        }
    }

    private fun metricLabel(metric: String): String = when {
        metric == "cpu" -> "CPU usage"
        metric == "mem" -> "Memory usage"
        metric.startsWith("disk:") -> "Disk usage (${metric.removePrefix("disk:")})"
        else -> metric
    }

    private fun notify(ctx: android.content.Context, id: Int, title: String, text: String) {
        if (android.os.Build.VERSION.SDK_INT >= 33 &&
            androidx.core.content.ContextCompat.checkSelfPermission(
                ctx, android.Manifest.permission.POST_NOTIFICATIONS
            ) != android.content.pm.PackageManager.PERMISSION_GRANTED
        ) return
        val builder = android.app.Notification.Builder(ctx, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.stat_notify_error)
            .setContentTitle(title)
            .setContentText(text)
            .setAutoCancel(true)
        androidx.core.app.NotificationManagerCompat.from(ctx).notify(id, builder.build())
    }

    private fun cancel(ctx: android.content.Context, id: Int) {
        androidx.core.app.NotificationManagerCompat.from(ctx).cancel(id)
    }
}

/// P7-05: notification channel, created once at app start.
private fun MainActivity.createMonitorChannel() {
    val channel = android.app.NotificationChannel(
        MonitorAlerts.CHANNEL_ID,
        "Resource alerts",
        android.app.NotificationManager.IMPORTANCE_DEFAULT,
    )
    getSystemService(android.app.NotificationManager::class.java).createNotificationChannel(channel)
}

private sealed interface Screen {
    data object Home : Screen
    data object Profiles : Screen
    data object KnownHosts : Screen
    data object Settings : Screen
    data object Diagnostics : Screen
    data class Terminal(val sessionId: String) : Screen
    data class Vnc(val profileId: String) : Screen
    data class Rdp(val profileId: String) : Screen
    data class Tunnels(val profileId: String) : Screen
    data class Monitor(val profileId: String) : Screen
    data class Automation(val profileId: String) : Screen
}

@Composable
private fun AppRoot() {
    // P8-05 `general.ui.density` consumer: compact shrinks the default
    // body/label font scale app-wide (list rows render denser).
    val compact = runCatching {
        Core.settingsStoredValue("general.ui.density")?.asString == "compact"
    }.getOrDefault(false)
    androidx.compose.material3.MaterialTheme(
        typography = if (compact) {
            MaterialTheme.typography.copy(
                bodyLarge = MaterialTheme.typography.bodyLarge.copy(fontSize = 13.sp),
                bodyMedium = MaterialTheme.typography.bodyMedium.copy(fontSize = 11.sp),
                labelSmall = MaterialTheme.typography.labelSmall.copy(fontSize = 9.sp),
            )
        } else {
            MaterialTheme.typography
        },
    ) {
        AppRootContent()
    }
}

@Composable
private fun AppRootContent() {
    var vaultStatus by remember { mutableStateOf(-1) }
    var vaultError by remember { mutableStateOf<String?>(null) }
    var screen by remember { mutableStateOf<Screen>(Screen.Home) }
    var read1 by remember { mutableStateOf("pending") } // v0.10.5 diagnostics
    var read2 by remember { mutableStateOf("pending") }
    var retryTick by remember { mutableIntStateOf(0) } // bumped by the error screen's retry
    // v0.10.5: init gate — vaultStatus is only meaningful after core init
    // succeeded. -1 before that is NOT a core error, it is "not ready yet"
    // (the runtime slot is filled by Core.init in onCreate).
    val inited = Core.initCalled
    val activity = androidx.compose.ui.platform.LocalContext.current as MainActivity
    // v0.10.5 first-read protocol: read #1 immediately, read #2 after
    // 500 ms — both recorded for the error screen. No runCatching-swallow:
    // a thrown JNI error IS the diagnostic; show its class+message instead
    // of silently degrading to -1. Read #2 agreeing non-negative is final;
    // a disagreement or throw is itself the diagnostic shown on screen.
    LaunchedEffect(inited, retryTick) {
        if (!inited) return@LaunchedEffect
        try {
            println("RS: AppRoot read#1 vaultStatus()")
            vaultStatus = Core.vaultStatus()
            read1 = "ok: $vaultStatus"
        } catch (t: Throwable) {
            read1 = "THREW: ${t.javaClass.name}: ${t.message}"
            vaultError = "read#1: ${t.javaClass.name}: ${t.message}"
        }
        kotlinx.coroutines.delay(500)
        try {
            println("RS: AppRoot read#2 vaultStatus()")
            val second = Core.vaultStatus()
            read2 = "ok: $second"
            if (vaultStatus < 0 && second >= 0) {
                vaultStatus = second // read#1 raced init; read#2 is authoritative
            }
        } catch (t: Throwable) {
            read2 = "THREW: ${t.javaClass.name}: ${t.message}"
            if (vaultError == null) {
                vaultError = "read#2 after 500ms: ${t.javaClass.name}: ${t.message}"
            }
        }
    }
    // P7-05: pull the core's event bus (monitor alerts) and surface opens /
    // closes as system notifications. Runs for the whole app lifetime.
    LaunchedEffect(Unit) {
        while (true) {
            runCatching { Core.eventPump() }.getOrNull()?.let { json ->
                MonitorAlerts.handleBatch(json, activity)
            }
            kotlinx.coroutines.delay(250)
        }
    }
    when {
        inited && (vaultStatus < 0 || vaultError != null) -> VaultErrorScreen(
            status = vaultStatus,
            detail = vaultError
                ?: "vaultStatus() returned $vaultStatus (runtime slot empty or JNI error)",
            read1 = read1,
            read2 = read2,
            onRetry = {
                // v0.10.5: retry = re-run the exact first-read protocol
                // (two reads 500 ms apart) instead of a single blind poll.
                vaultError = null
                vaultStatus = -1
                read1 = "pending"
                read2 = "pending"
                retryTick++
            },
        )
        vaultStatus == 2 -> UnlockScreen { vaultStatus = 1 }
        vaultStatus == 0 -> CreateVaultScreen { vaultStatus = 1 }
        vaultStatus == 1 -> when (val s = screen) {
            is Screen.Home -> HomeScreen(
                onProfiles = { screen = Screen.Profiles },
                onDiagnostics = { screen = Screen.Diagnostics },
                onSettings = { screen = Screen.Settings },
                onTerminal = { sid -> screen = Screen.Terminal(sid) },
                refresh = { println("RS: AppRoot refresh vaultStatus()"); vaultStatus = Core.vaultStatus() },
            )
            is Screen.Profiles -> ProfilesScreen(
                onOpen = { sid -> screen = Screen.Terminal(sid) },
                onOpenVnc = { pid -> screen = Screen.Vnc(pid) },
                onOpenRdp = { pid -> screen = Screen.Rdp(pid) },
                onTunnels = { pid -> screen = Screen.Tunnels(pid) },
                onMonitor = { pid -> screen = Screen.Monitor(pid) },
                onAutomation = { pid -> screen = Screen.Automation(pid) },
                onKnownHosts = { screen = Screen.KnownHosts },
                onBack = { screen = Screen.Home },
            )
            is Screen.KnownHosts -> KnownHostsScreen(onBack = { screen = Screen.Home })
            is Screen.Terminal -> TerminalScreen(
                sessionId = s.sessionId,
                onClose = { screen = Screen.Home },
            )
            is Screen.Vnc -> VncScreen(
                profileId = s.profileId,
                onClose = { screen = Screen.Home },
            )
            is Screen.Rdp -> RdpScreen(
                profileId = s.profileId,
                onClose = { screen = Screen.Home },
            )
            is Screen.Tunnels -> TunnelsScreen(
                profileId = s.profileId,
                onClose = { screen = Screen.Profiles },
            )
            is Screen.Diagnostics -> DiagnosticsScreen(onClose = { screen = Screen.Home })
            is Screen.Settings -> SettingsScreen(onClose = { screen = Screen.Home })
            is Screen.Monitor -> MonitorScreen(
                profileId = s.profileId,
                onClose = { screen = Screen.Profiles },
            )
            is Screen.Automation -> AutomationScreen(
                profileId = s.profileId,
                onClose = { screen = Screen.Profiles },
            )
        }
        else -> Text("core error: unexpected vault status $vaultStatus") // unreachable: <0 handled above
    }
}

/** v0.10.5: honest failure surface when the core runtime is unusable
 *  (vaultStatus() threw or returned < 0 after init succeeded). Full
 *  diagnostics to separate the three candidate causes ON DEVICE:
 *   - JNI throw → read#1/read#2 exception class+message (detail row),
 *   - empty runtime slot → both reads return -1 with no throw while
 *     init.log shows `[jni] nativeInit outcome=init_ok`,
 *   - init never ran → init.log missing or without any [jni] row.
 *  Plus: library load state, init gate flag, a live re-read (read#3),
 *  nativeLastError (cleared by reads — captured at screen entry), and
 *  the Rust-side trace filesDir/init.log. One-tap copy for the report. */
@Composable
private fun VaultErrorScreen(
    status: Int,
    detail: String,
    read1: String,
    read2: String,
    onRetry: () -> Unit,
) {
    val context = androidx.compose.ui.platform.LocalContext.current
    // Captured once per composition of this screen: nativeLastError is
    // CLEARED on read, so every recomposition would otherwise drain it.
    val lastErr = runCatching { Core.lastError() }.getOrNull()
    val probe = runCatching { Core.vaultStatus() }
    val probeText = probe.getOrNull()?.toString()
        ?: "THREW: ${probe.exceptionOrNull()?.javaClass?.name}: ${probe.exceptionOrNull()?.message}"
    val deviceLine = "device: android ${android.os.Build.VERSION.RELEASE} " +
        "(API ${android.os.Build.VERSION.SDK_INT}), abi " +
        "${android.os.Build.SUPPORTED_ABIS.firstOrNull() ?: "?"}, " +
        "${android.os.Build.MANUFACTURER} ${android.os.Build.MODEL}"
    // v0.10.5 canary: non-12345 = the JVM is NOT resolving into this .so.
    val canary = runCatching { Core.jniCanary() }.getOrElse { -99999 }
    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(24.dp)
            .verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(
            "Core error (vault status $status)",
            style = MaterialTheme.typography.titleLarge,
            color = MaterialTheme.colorScheme.error,
        )
        SelectionContainer {
            Text(
                detail,
                style = MaterialTheme.typography.bodySmall,
            )
        }
        SelectionContainer {
            Text(
                buildString {
                    append(deviceLine).append('\n').append("canary jniCanary(): ").append(canary.toString()).append('\n')
                    append("libraryLoaded: ${Core.libraryLoaded}\n")
                    append("init called (inited flag): ${Core.initCalled}\n")
                    append("vaultStatus read#1: $read1\n")
                    append("vaultStatus read#2 (+500 ms): $read2\n")
                    append("vaultStatus probe (read#3, now): $probeText\n")
                    append("nativeLastError: ${lastErr ?: "(none pending)"}\n")
                },
                style = MaterialTheme.typography.bodySmall,
            )
        }
        Text("init.log:", style = MaterialTheme.typography.titleSmall)
        val initLog = StartupGuard.readInitLog(context)
        if (initLog.isNotEmpty()) {
            SelectionContainer {
                Text(initLog, style = MaterialTheme.typography.bodySmall)
            }
        } else {
            SelectionContainer {
                Text(
                    "(init.log empty/missing — core init never wrote it; " +
                        "with libraryLoaded=false the .so itself never loaded)",
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(onClick = {
                val report = buildString {
                    append("Core error (vault status $status)\n")
                    append(detail).append('\n')
                    append(deviceLine).append('\n').append("canary jniCanary(): ").append(canary.toString()).append('\n')
                    append("libraryLoaded: ${Core.libraryLoaded}\n")
                    append("init called (inited flag): ${Core.initCalled}\n")
                    append("vaultStatus read#1: $read1\n")
                    append("vaultStatus read#2 (+500 ms): $read2\n")
                    append("vaultStatus probe (read#3, now): $probeText\n")
                    append("nativeLastError: ${lastErr ?: "(none pending)"}\n")
                    if (initLog.isNotEmpty()) {
                        append("--- init.log ---\n").append(initLog)
                    } else {
                        append("--- init.log --- (empty/missing)")
                    }
                }
                val cm = context.getSystemService(android.content.Context.CLIPBOARD_SERVICE)
                    as android.content.ClipboardManager
                cm.setPrimaryClip(android.content.ClipData.newPlainText("core error", report))
                Toast.makeText(context, "Detail tersalin", Toast.LENGTH_SHORT).show()
            }) { Text("Salin detail") }
            OutlinedButton(onClick = onRetry) { Text("Coba lagi") }
        }
    }
}

/** v0.10.5: shown until the startup guard reports core init success —
 *  AppRoot must never read the runtime slot before that (an empty slot
 *  IS the -1 the user reported). */
@Composable
private fun InitializingScreen() {
    Column(
        modifier = Modifier.fillMaxSize().padding(24.dp),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = androidx.compose.ui.Alignment.CenterHorizontally,
    ) {
        Text("Initializing…", style = MaterialTheme.typography.titleMedium)
        Text(
            "menyiapkan core (db migrate + vault)…",
            style = MaterialTheme.typography.bodySmall,
        )
    }
}

@Composable
private fun UnlockScreen(onUnlocked: () -> Unit) {
    var pass by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    Column(
        modifier = Modifier.fillMaxSize().padding(24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text("Vault locked", style = MaterialTheme.typography.titleLarge)
        OutlinedTextField(value = pass, onValueChange = { pass = it }, label = { Text("Passphrase") })
        Button(onClick = {
            error = runCatching { Core.vaultUnlock(pass) }.exceptionOrNull()?.message
            if (error == null) onUnlocked()
        }) { Text("Unlock") }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
    }
}

@Composable
private fun CreateVaultScreen(onCreated: () -> Unit) {
    var pass by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    Column(
        modifier = Modifier.fillMaxSize().padding(24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text("Create vault", style = MaterialTheme.typography.titleLarge)
        OutlinedTextField(value = pass, onValueChange = { pass = it }, label = { Text("New passphrase") })
        Button(onClick = {
            error = runCatching { Core.vaultCreate(pass) }.exceptionOrNull()?.message
            if (error == null) onCreated()
        }) { Text("Create") }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
    }
}

@Composable
private fun HomeScreen(
    onProfiles: () -> Unit,
    onDiagnostics: () -> Unit,
    onSettings: () -> Unit,
    onTerminal: (String) -> Unit,
    refresh: () -> Unit,
) {
    var sessions by remember { mutableStateOf(listOf<String>()) }
    Column(
        modifier = Modifier.fillMaxSize().padding(24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text("Remote Studio", style = MaterialTheme.typography.titleLarge)
        Text("core version: ${runCatching { Core.coreVersion() }.getOrElse { "error" }}")
        Button(onClick = onProfiles) { Text("Hosts") }
        OutlinedButton(onClick = onDiagnostics) { Text("Network diagnostics") }
        OutlinedButton(onClick = onSettings) { Text("Settings") }
        Text("Live sessions", style = MaterialTheme.typography.titleMedium)
        LaunchedEffect(Unit) {
            sessions = runCatching {
                Core.terminalSessions()?.let { org.json.JSONArray(it).let { a -> (0 until a.length()).map { a.getString(it) } } } ?: emptyList()
            }.getOrDefault(emptyList())
        }
        sessions.forEach { sid ->
            OutlinedButton(onClick = { onTerminal(sid) }) { Text("Terminal $sid") }
        }
        OutlinedButton(onClick = refresh) { Text("Refresh vault status") }
    }
}

@Composable
private fun ProfilesScreen(
    onOpen: (String) -> Unit,
    onOpenVnc: (String) -> Unit,
    onOpenRdp: (String) -> Unit,
    onTunnels: (String) -> Unit,
    onMonitor: (String) -> Unit,
    onAutomation: (String) -> Unit,
    onKnownHosts: () -> Unit,
    onBack: () -> Unit,
) {
    var profiles by remember { mutableStateOf(listOf<Core.Profile>()) }
    var name by remember { mutableStateOf("") }
    var host by remember { mutableStateOf("") }
    var port by remember { mutableStateOf("22") }
    var user by remember { mutableStateOf("") }
    var pass by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    var trustPrompt by remember { mutableStateOf<TrustPromptState?>(null) }

    fun reload() {
        profiles = runCatching { Core.profiles() }.getOrElse { emptyList() }
    }
    LaunchedEffect(Unit) { reload() }

    Column(
        modifier = Modifier.fillMaxSize().padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text("Hosts", style = MaterialTheme.typography.titleLarge)
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick = onKnownHosts) { Text("Known hosts") }
                OutlinedButton(onClick = onBack) { Text("Back") }
            }
        }
        profiles.forEach { p ->
            OutlinedButton(onClick = {
                if (p.protocol == "vnc") {
                    onOpenVnc(p.id)
                    return@OutlinedButton
                }
                if (p.protocol == "rdp") {
                    onOpenRdp(p.id)
                    return@OutlinedButton
                }
                runCatching { Core.terminalConnect(p.id) }
                    .onSuccess { sid -> onOpen(sid ?: return@OutlinedButton) }
                    .onFailure { e ->
                        if (e.message?.contains("trust-pending") == true) {
                            // First use of this host key: surface the recorded
                            // fingerprint for an explicit accept (spec §3).
                            trustPrompt = TrustPromptState(p.host, p.port)
                            error = null
                        } else {
                            error = e.message
                        }
                    }
            }) { Text("${p.name} — ${p.protocol} ${p.host}:${p.port}") }
            if (p.protocol == "ssh") {
                OutlinedButton(onClick = { onTunnels(p.id) }) { Text("Tunnels…") }
                OutlinedButton(onClick = { onMonitor(p.id) }) { Text("Monitor…") }
                OutlinedButton(onClick = { onAutomation(p.id) }) { Text("Run…") }
            }
        }
        Text("New host (password auth)", style = MaterialTheme.typography.titleMedium)
        OutlinedTextField(value = name, onValueChange = { name = it }, label = { Text("Name") })
        OutlinedTextField(value = host, onValueChange = { host = it }, label = { Text("Host") })
        OutlinedTextField(value = port, onValueChange = { port = it }, label = { Text("Port") })
        OutlinedTextField(value = user, onValueChange = { user = it }, label = { Text("Username") })
        OutlinedTextField(value = pass, onValueChange = { pass = it }, label = { Text("Password") })
        Button(onClick = {
            val body = org.json.JSONObject()
                .put("name", name).put("host", host)
                .put("port", port.toIntOrNull() ?: 22)
                .put("username", user).put("password", pass)
            runCatching { Core.profileCreate(body.toString()) }
                .onSuccess { name = ""; host = ""; user = ""; pass = ""; reload() }
                .onFailure { error = it.message }
        }) { Text("Save host") }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
    }
    trustPrompt?.let { state ->
        TrustPromptDialog(
            state = state,
            onAcceptRetry = {
                val ok = runCatching { Core.knownHostConfirm(state.host, state.port) }.isSuccess
                trustPrompt = null
                if (ok) {
                    // The reconnect is the real accept: retry the matching profile.
                    profiles.firstOrNull { it.host == state.host && it.port == state.port }?.let { p ->
                        runCatching { Core.terminalConnect(p.id) }
                            .onSuccess { sid -> onOpen(sid ?: return@let) }
                            .onFailure { e -> error = e.message }
                    }
                } else {
                    error = "could not record trust for ${state.host}:${state.port}"
                }
            },
            onRejectForget = {
                runCatching { Core.knownHostForget(state.host, state.port) }
                trustPrompt = null
                error = "Connection canceled: ${state.host} not trusted"
            },
            onDismiss = { trustPrompt = null },
        )
    }
}

/** Pending host-key trust decision keyed by (host, port). */
private data class TrustPromptState(val host: String, val port: Int)

@Composable
private fun TrustPromptDialog(
    state: TrustPromptState,
    onAcceptRetry: () -> Unit,
    onRejectForget: () -> Unit,
    onDismiss: () -> Unit,
) {
    // The recorded fingerprint for this host:port comes from the trust store
    // (the verifier saved it unconfirmed on first sighting).
    var rows by remember { mutableStateOf(listOf<Core.TrustRow>()) }
    LaunchedEffect(state) {
        rows = runCatching { Core.knownHostRows() }
            .getOrElse { emptyList() }
            .filter { it.host == state.host && it.port == state.port }
    }
    androidx.compose.material3.AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Unknown host key") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("First connection to ${state.host}:${state.port}.")
                Text("Fingerprint (SHA-256):", style = MaterialTheme.typography.labelLarge)
                rows.forEach { r ->
                    Text(r.fingerprint, fontFamily = FontFamily.Monospace)
                    Text(r.keyType, style = MaterialTheme.typography.bodySmall)
                }
                if (rows.isEmpty()) Text("(recording key… retry to refresh)")
                Text("Verify out-of-band before trusting. Accept only if it matches.", style = MaterialTheme.typography.bodySmall)
            }
        },
        confirmButton = {
            Button(onClick = onAcceptRetry) { Text("Accept & connect") }
        },
        dismissButton = {
            OutlinedButton(onClick = onRejectForget) { Text("Reject & forget") }
        },
    )
}

@Composable
private fun TerminalScreen(sessionId: String, onClose: () -> Unit) {
    var screen by remember { mutableStateOf<Core.Screen?>(null) }
    var input by remember { mutableStateOf("") }

    // Real poll of the Rust-rendered grid; 100 ms ≈ 10 fps text refresh.
    LaunchedEffect(sessionId) {
        while (true) {
            screen = withContext(Dispatchers.Default) {
                runCatching { Core.screen(sessionId) }.getOrNull()
            }
            kotlinx.coroutines.delay(100)
        }
    }

    Column(
        modifier = Modifier.fillMaxSize().padding(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text("Terminal", style = MaterialTheme.typography.titleMedium)
            OutlinedButton(onClick = {
                runCatching { Core.terminalClose(sessionId) }
                onClose()
            }) { Text("Close") }
        }
        val s = screen
        if (s == null) {
            Text("connecting…")
        } else {
            Text("${s.cols}x${s.rows} · scrollback ${s.scrollbackLen}", style = MaterialTheme.typography.labelSmall)
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f)
                    .verticalScroll(rememberScrollState())
                    .horizontalScroll(rememberScrollState())
                    .background(Color.Black)
                    .padding(4.dp),
            ) {
                s.lines.forEachIndexed { row, line ->
                    Text(
                        // Real cursor position from the renderer state machine.
                        if (row == s.cursorRow && line.length >= s.cursorCol) {
                            line.substring(0, s.cursorCol) + "▮" +
                                line.substring(s.cursorCol)
                        } else {
                            line
                        },
                        fontFamily = FontFamily.Monospace,
                        fontSize = 12.sp,
                        color = Color(0xFFD8D8D8),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }
            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    value = input,
                    onValueChange = { input = it },
                    modifier = Modifier.weight(1f),
                    label = { Text("Command") },
                )
                Button(onClick = {
                    // Real PTY write; \r = Enter.
                    runCatching { Core.terminalInput(sessionId, input + "\r") }
                    input = ""
                }) { Text("Send") }
            }
        }
    }
}

@Composable
private fun KnownHostsScreen(onBack: () -> Unit) {
    var rows by remember { mutableStateOf(listOf<Core.TrustRow>()) }
    var error by remember { mutableStateOf<String?>(null) }

    fun reload() {
        rows = runCatching { Core.knownHostRows() }.getOrElse { emptyList() }
    }
    LaunchedEffect(Unit) { reload() }

    Column(
        modifier = Modifier.fillMaxSize().padding(16.dp).verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text("Known hosts", style = MaterialTheme.typography.titleLarge)
            OutlinedButton(onClick = onBack) { Text("Back") }
        }
        if (rows.isEmpty()) Text("No hosts recorded yet.")
        rows.forEach { r ->
            Column(modifier = Modifier.fillMaxWidth()) {
                Text("${r.host}:${r.port} — ${r.keyType}", style = MaterialTheme.typography.titleSmall)
                Text(r.fingerprint, fontFamily = FontFamily.Monospace)
                Text(
                    if (r.confirmed) "trusted" else "pending confirmation",
                    color = if (r.confirmed) MaterialTheme.colorScheme.primary
                            else MaterialTheme.colorScheme.error,
                )
                OutlinedButton(onClick = {
                    runCatching { Core.knownHostForget(r.host, r.port) }
                        .onSuccess { reload() }
                        .onFailure { e -> error = e.message }
                }) { Text("Forget") }
            }
        }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
    }
}

/**
 * VNC viewer screen (P4-05): pulls real framebuffer snapshots from the core
 * at ~10 fps on IO, decodes to Bitmap, renders in an Image; direct-mode
 * pointer input (absolute tap) + a minimal key row (Enter/arrows/etc.).
 */
@Composable
private fun VncScreen(profileId: String, onClose: () -> Unit) {
    var viewer by remember { mutableStateOf<dev.remotestudio.core.VncViewer?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var tick by remember { mutableIntStateOf(0) }

    LaunchedEffect(Unit) {
        withContext(Dispatchers.IO) {
            try {
                val v = dev.remotestudio.core.VncViewer(Core)
                v.connect(profileId)
                viewer = v
            } catch (e: Exception) {
                error = e.message ?: "vnc connect failed"
            }
        }
    }
    DisposableEffect(Unit) {
        onDispose { viewer?.close() }
    }
    // Frame pump: real snapshot pull per tick.
    LaunchedEffect(viewer) {
        while (viewer != null) {
            withContext(Dispatchers.IO) {
                if (viewer?.renderFrame() != true) {
                    // No frame yet (server idle): keep polling.
                }
            }
            tick++
            kotlinx.coroutines.delay(100)
        }
    }

    Column(modifier = Modifier.fillMaxSize()) {
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text("VNC $profileId", style = MaterialTheme.typography.titleMedium)
            OutlinedButton(onClick = onClose) { Text("Close") }
        }
        error?.let {
            Text(it, color = MaterialTheme.colorScheme.error)
            return@Column
        }
        val v = viewer
        if (v == null) {
            Text("connecting…")
            return@Column
        }
        val placeholder = remember {
            android.graphics.Bitmap.createBitmap(1, 1, android.graphics.Bitmap.Config.ARGB_8888).asImageBitmap()
        }
        androidx.compose.foundation.Image(
            bitmap = v.bitmap?.asImageBitmap() ?: placeholder,
            contentDescription = "VNC framebuffer",
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .pointerInput(Unit) {
                    detectTapGestures { offset ->
                        v.directTap(offset.x, offset.y)
                    }
                },
        )
        Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            listOf("Esc", "Tab", "Enter", "Home", "End", "PageUp", "PageDown", "Left", "Up", "Down", "Right").forEach { k ->
                OutlinedButton(onClick = { v.tapKey(k) }, contentPadding = PaddingValues(4.dp)) {
                    Text(k, style = MaterialTheme.typography.labelSmall)
                }
            }
        }
        Text("frames tick $tick", style = MaterialTheme.typography.labelSmall)
    }
}

/**
 * RDP viewer screen (P5-03): pulls real composited snapshots from the core
 * at ~10 fps on IO, decodes to Bitmap, renders in an Image; direct-mode
 * pointer input (absolute tap) + key row through the Android keycode table.
 */
@Composable
private fun RdpScreen(profileId: String, onClose: () -> Unit) {
    val context = androidx.compose.ui.platform.LocalContext.current
    val scope = rememberCoroutineScope()
    var viewer by remember { mutableStateOf<dev.remotestudio.core.RdpViewer?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var tick by remember { mutableIntStateOf(0) }

    LaunchedEffect(Unit) {
        withContext(Dispatchers.IO) {
            try {
                val v = dev.remotestudio.core.RdpViewer(Core)
                v.connect(profileId)
                viewer = v
            } catch (e: Exception) {
                error = e.message ?: "rdp connect failed"
            }
        }
    }
    DisposableEffect(Unit) {
        onDispose { viewer?.close() }
    }
    // Frame pump: real snapshot pull per tick.
    LaunchedEffect(viewer) {
        while (viewer != null) {
            withContext(Dispatchers.IO) {
                if (viewer?.renderFrame() != true) {
                    // No frame yet (server idle): keep polling.
                }
            }
            tick++
            kotlinx.coroutines.delay(100)
        }
    }

    Column(modifier = Modifier.fillMaxSize()) {
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text("RDP $profileId", style = MaterialTheme.typography.titleMedium)
            OutlinedButton(onClick = onClose) { Text("Close") }
        }
        error?.let {
            Text(it, color = MaterialTheme.colorScheme.error)
            return@Column
        }
        val v = viewer
        if (v == null) {
            Text("connecting…")
            return@Column
        }
        val placeholder = remember {
            android.graphics.Bitmap.createBitmap(1, 1, android.graphics.Bitmap.Config.ARGB_8888).asImageBitmap()
        }
        androidx.compose.foundation.Image(
            bitmap = v.bitmap?.asImageBitmap() ?: placeholder,
            contentDescription = "RDP framebuffer",
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .pointerInput(Unit) {
                    detectTapGestures { offset ->
                        v.directTap(offset.x, offset.y)
                    }
                },
        )

        Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            OutlinedButton(
                onClick = {
                    val cm = context.getSystemService(android.content.Context.CLIPBOARD_SERVICE)
                        as android.content.ClipboardManager
                    val text = cm.primaryClip?.getItemAt(0)?.text?.toString().orEmpty()
                    if (text.isNotEmpty()) v.copyLocalToRemote(text)
                },
                contentPadding = PaddingValues(4.dp),
            ) { Text("Clip→", style = MaterialTheme.typography.labelSmall) }
            OutlinedButton(
                onClick = {
                    scope.launch {
                        val text = v.pasteRemoteClipboard()
                        if (text != null) {
                            ClipboardAutoClear.set(context, "rdp", text)
                        }
                    }
                },
                contentPadding = PaddingValues(4.dp),
            ) { Text("→Clip", style = MaterialTheme.typography.labelSmall) }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            listOf("Esc", "Tab", "Return", "Home", "End", "PageUp", "PageDown", "Left", "Up", "Down", "Right").forEach { k ->
                OutlinedButton(onClick = { v.tapKey(k) }, contentPadding = PaddingValues(4.dp)) {
                    Text(k, style = MaterialTheme.typography.labelSmall)
                }
            }
        }
        Text("frames tick $tick", style = MaterialTheme.typography.labelSmall)
    }
}

/** Data row for one tunnel rule as surfaced by `tunnelRules`. */
private data class TunnelRuleRow(
    val id: Long,
    val profileId: String,
    val kind: String,
    val bindAddress: String,
    val bindPort: Int,
    val targetHost: String,
    val targetPort: Int,
    val enabled: Boolean,
)

/** One opened tunnel from `tunnelOpen`. */
private data class LiveTunnelRow(val ruleId: Long, val boundPort: Int)

private fun parseRules(json: String?): List<TunnelRuleRow> {
    if (json == null) return emptyList()
    return runCatching {
        val arr = org.json.JSONArray(json)
        (0 until arr.length()).map { i ->
            val o = arr.getJSONObject(i)
            TunnelRuleRow(
                id = o.getLong("id"),
                profileId = o.getString("profileId"),
                kind = o.getString("kind"),
                bindAddress = o.optString("bindAddress", "127.0.0.1"),
                bindPort = o.optInt("bindPort", 0),
                targetHost = o.optString("targetHost", ""),
                targetPort = o.optInt("targetPort", 0),
                enabled = o.optBoolean("enabled", true),
            )
        }
    }.getOrElse { emptyList() }
}

private fun parseLive(json: String?): List<LiveTunnelRow> {
    if (json == null) return emptyList()
    return runCatching {
        val arr = org.json.JSONArray(json)
        (0 until arr.length()).map { i ->
            val o = arr.getJSONObject(i)
            LiveTunnelRow(o.getLong("ruleId"), o.getInt("boundPort"))
        }
    }.getOrElse { emptyList() }
}

@Composable
private fun TunnelsScreen(profileId: String, onClose: () -> Unit) {
    var rules by remember { mutableStateOf(listOf<TunnelRuleRow>()) }
    var live by remember { mutableStateOf(listOf<LiveTunnelRow>()) }
    var kind by remember { mutableStateOf("local") }
    var bindAddress by remember { mutableStateOf("127.0.0.1") }
    var bindPort by remember { mutableStateOf("0") }
    var targetHost by remember { mutableStateOf("") }
    var targetPort by remember { mutableStateOf("") }
    var enabled by remember { mutableStateOf(true) }
    var editingId by remember { mutableStateOf<Long?>(null) }
    var error by remember { mutableStateOf<String?>(null) }

    fun reload() {
        rules = parseRules(runCatching { Core.tunnelRules(profileId) }.getOrNull())
    }
    LaunchedEffect(Unit) { reload() }

    Column(
        modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text("Tunnels", style = MaterialTheme.typography.titleLarge)
            OutlinedButton(onClick = onClose) { Text("Back") }
        }
        rules.forEach { r ->
            Column(modifier = Modifier.fillMaxWidth()) {
                Text(
                    "#${r.id} ${r.kind} ${r.bindAddress}:${if (r.bindPort == 0) "*" else r.bindPort}" +
                        (if (r.kind != "dynamic") " → ${r.targetHost}:${r.targetPort}" else " (SOCKS5)") +
                        if (r.enabled) "" else " (disabled)",
                    style = MaterialTheme.typography.bodyMedium,
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(onClick = {
                        editingId = r.id
                        kind = r.kind
                        bindAddress = r.bindAddress
                        bindPort = r.bindPort.toString()
                        targetHost = r.targetHost
                        targetPort = r.targetPort.toString()
                        enabled = r.enabled
                    }) { Text("Edit") }
                    OutlinedButton(onClick = {
                        runCatching { Core.tunnelRuleDelete(r.id) }
                            .onFailure { error = it.message }
                        reload()
                    }) { Text("Delete") }
                }
            }
        }
        if (rules.isEmpty()) Text("No rules yet.", style = MaterialTheme.typography.bodySmall)

        Text(
            if (editingId == null) "New rule" else "Edit rule #${editingId}",
            style = MaterialTheme.typography.titleMedium,
        )
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            listOf("local", "remote", "dynamic").forEach { k ->
                OutlinedButton(
                    onClick = { kind = k },
                    colors = androidx.compose.material3.ButtonDefaults.outlinedButtonColors(
                        contentColor = if (kind == k) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurface,
                    ),
                ) { Text(k) }
            }
        }
        if (kind != "dynamic") {
            OutlinedTextField(value = targetHost, onValueChange = { targetHost = it }, label = { Text("Target host") })
            OutlinedTextField(value = targetPort, onValueChange = { targetPort = it }, label = { Text("Target port") })
        } else {
            Text("Dynamic = local SOCKS5 proxy through the SSH session.", style = MaterialTheme.typography.bodySmall)
        }
        OutlinedTextField(value = bindAddress, onValueChange = { bindAddress = it }, label = { Text("Bind address") })
        OutlinedTextField(value = bindPort, onValueChange = { bindPort = it }, label = { Text("Bind port (0 = auto)") })
        Row(verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
            androidx.compose.material3.Switch(checked = enabled, onCheckedChange = { enabled = it })
            Text("Enabled", modifier = Modifier.padding(start = 8.dp))
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(onClick = {
                val body = org.json.JSONObject()
                    .put("profileId", profileId)
                    .put("kind", kind)
                    .put("bindAddress", bindAddress)
                    .put("bindPort", bindPort.toIntOrNull() ?: 0)
                    .put("targetHost", targetHost)
                    .put("targetPort", targetPort.toIntOrNull() ?: 0)
                    .put("enabled", enabled)
                if (editingId != null) body.put("id", editingId)
                runCatching { Core.tunnelRuleSave(body.toString()) }
                    .onSuccess {
                        error = null
                        editingId = null
                        targetHost = ""
                        targetPort = ""
                        bindPort = "0"
                        reload()
                    }
                    .onFailure { error = it.message }
            }) { Text("Save rule") }
            if (editingId != null) {
                OutlinedButton(onClick = {
                    editingId = null
                    targetHost = ""
                    targetPort = ""
                }) { Text("Cancel") }
            }
        }

        Text("Live tunnels", style = MaterialTheme.typography.titleMedium)
        if (live.isEmpty()) Text("Not opened.", style = MaterialTheme.typography.bodySmall)
        live.forEach { l ->
            Text("rule #${l.ruleId} listening on port ${l.boundPort}", style = MaterialTheme.typography.bodyMedium)
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(onClick = {
                runCatching { Core.tunnelOpen(profileId) }
                    .onSuccess { json ->
                        live = parseLive(json)
                        error = null
                        reload()
                    }
                    .onFailure { error = it.message }
            }) { Text("Open now") }
            OutlinedButton(onClick = {
                runCatching { Core.tunnelCloseAll() }
                    .onSuccess {
                        live = emptyList()
                        error = null
                    }
                    .onFailure { error = it.message }
            }) { Text("Close all") }
        }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
    }
}

// ---- Network diagnostics (P6-03/M17) ------------------------------------

private data class PingRow(val from: String, val rttMs: Double, val seq: Int, val size: Int)
private data class HopRow(val ttl: Int, val from: String?, val reached: Boolean, val note: String?)
private data class MdnsRow(
    val instance: String,
    val serviceType: String,
    val host: String,
    val port: Int,
    val txt: List<String>,
    val responder: String,
)
private data class PortRow(val port: Int, val open: Boolean, val service: String)

/**
 * P8-01 Settings Center (docs/03-settings/settings-architecture.md UX
 * contract): search box, favorites section, category groups, typed editors
 * (int/float field, enum variants, bool toggle), description + application
 * point badge, reset single/category/all with confirmation, export/import.
 * All state lives in the core (favorites + recent in app-db; values in
 * settings-engine).
 */
@Composable
private fun SettingsScreen(onClose: () -> Unit) {
    var rows by remember { mutableStateOf(listOf<Core.SettingsRow>()) }
    var query by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    var pendingReset by remember { mutableStateOf<Core.SettingsRow?>(null) }
    var pendingResetCategory by remember { mutableStateOf<String?>(null) }
    var confirmAllReset by remember { mutableStateOf(false) }
    var transferText by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()

    fun reload() {
        scope.launch(Dispatchers.IO) {
            val result = runCatching {
                if (query.isBlank()) Core.settingsRows() else Core.settingsSearchRows(query)
            }
            withContext(Dispatchers.Main) {
                result.onSuccess { rows = it }
                    .onFailure { e -> error = e.message }
            }
        }
    }
    LaunchedEffect(Unit) { reload() }

    fun applyValue(row: Core.SettingsRow, json: String) {
        scope.launch(Dispatchers.IO) {
            val r = runCatching { Core.settingsSet(row.id, json) }
            withContext(Dispatchers.Main) { r.onFailure { e -> error = e.message } }
            reload()
        }
    }

    fun resetCategory(prefix: String) {
        scope.launch(Dispatchers.IO) {
            val r = runCatching { Core.settingsResetCategory(prefix) }
            withContext(Dispatchers.Main) { r.onFailure { e -> error = e.message } }
            reload()
        }
    }

    Column(
        modifier = Modifier.fillMaxSize().padding(16.dp).verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text("Settings", style = MaterialTheme.typography.titleLarge)
            OutlinedButton(onClick = onClose) { Text("Back") }
        }
        OutlinedTextField(
            value = query,
            onValueChange = { query = it; reload() },
            label = { Text("Search settings") },
            modifier = Modifier.fillMaxWidth(),
        )
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onClick = {
                scope.launch(Dispatchers.IO) {
                    val doc = runCatching { Core.settingsExport() }
                    withContext(Dispatchers.Main) {
                        doc.onSuccess { transferText = it }
                            .onFailure { e -> error = e.message }
                    }
                }
            }) { Text("Export") }
            OutlinedButton(onClick = {
                val txt = transferText
                if (txt == null) {
                    error = "Export first (or paste a document below)"
                } else {
                    scope.launch(Dispatchers.IO) {
                        val r = runCatching { Core.settingsImport(txt) }
                        withContext(Dispatchers.Main) {
                            r.onSuccess { n -> error = "Imported $n settings" }
                                .onFailure { e -> error = e.message }
                        }
                        reload()
                    }
                }
            }) { Text("Import shown") }
            OutlinedButton(onClick = { confirmAllReset = true }) { Text("Reset all") }
        }
        transferText?.let { txt ->
            OutlinedTextField(
                value = txt,
                onValueChange = { transferText = it },
                label = { Text("Export/import document (JSON)") },
                modifier = Modifier.fillMaxWidth().height(140.dp),
            )
        }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }

        if (query.isBlank()) {
            val favs = rows.filter { it.favorite }
            if (favs.isNotEmpty()) {
                Text("Favorites", style = MaterialTheme.typography.titleMedium)
                favs.forEach { row ->
                    SettingsRowView(row, onApply = ::applyValue, onReset = { pendingReset = row })
                }
            }
            rows.groupBy { it.category }.toSortedMap().forEach { (cat, catRows) ->
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    Text(cat, style = MaterialTheme.typography.titleMedium)
                    TextButton(onClick = { pendingResetCategory = cat }) { Text("Reset $cat") }
                }
                catRows.forEach { row ->
                    SettingsRowView(row, onApply = ::applyValue, onReset = { pendingReset = row })
                }
            }
        } else {
            if (rows.isEmpty()) Text("No settings match \"$query\".")
            rows.forEach { row ->
                SettingsRowView(row, onApply = ::applyValue, onReset = { pendingReset = row })
            }
        }
    }

    pendingReset?.let { row ->
        AlertDialog(
            onDismissRequest = { pendingReset = null },
            title = { Text("Reset ${row.id}?") },
            text = { Text("Restores the default value.") },
            confirmButton = {
                TextButton(onClick = {
                    val d = row.default
                    applyValue(row, org.json.JSONObject(mapOf("t" to d.t, "v" to d.v)).toString())
                    pendingReset = null
                }) { Text("Reset") }
            },
            dismissButton = { TextButton(onClick = { pendingReset = null }) { Text("Cancel") } },
        )
    }
    pendingResetCategory?.let { cat ->
        AlertDialog(
            onDismissRequest = { pendingResetCategory = null },
            title = { Text("Reset all \"$cat\" settings?") },
            text = { Text("Every $cat.* override returns to its default.") },
            confirmButton = {
                TextButton(onClick = {
                    resetCategory(cat)
                    pendingResetCategory = null
                }) { Text("Reset") }
            },
            dismissButton = { TextButton(onClick = { pendingResetCategory = null }) { Text("Cancel") } },
        )
    }
    if (confirmAllReset) {
        AlertDialog(
            onDismissRequest = { confirmAllReset = false },
            title = { Text("Reset ALL settings?") },
            text = { Text("Every global override returns to its default. Per-server rows are kept.") },
            confirmButton = {
                TextButton(onClick = {
                    confirmAllReset = false
                    scope.launch(Dispatchers.IO) {
                        val cats = runCatching {
                            Core.settingsRows().map { it.category }.distinct()
                        }.getOrDefault(emptyList())
                        cats.forEach { cat -> runCatching { Core.settingsResetCategory(cat) } }
                        withContext(Dispatchers.Main) { reload() }
                    }
                }) { Text("Reset all") }
            },
            dismissButton = { TextButton(onClick = { confirmAllReset = false }) { Text("Cancel") } },
        )
    }
}

/** One settings row: favorite star, description, application-point badge,
 * typed editor (bool toggle / enum variants / numeric field), reset. */
@Composable
private fun SettingsRowView(
    row: Core.SettingsRow,
    onApply: (Core.SettingsRow, String) -> Unit,
    onReset: (Core.SettingsRow) -> Unit,
) {
    Column(modifier = Modifier.fillMaxWidth()) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                if (row.favorite) "★" else "☆",
                modifier = Modifier.clickable { runCatching { Core.settingsFavoriteToggle(row.id) } },
            )
            Text(row.id, style = MaterialTheme.typography.titleSmall)
        }
        Text(row.description, style = MaterialTheme.typography.bodySmall)
        Text(
            "applies: ${row.applies.removePrefix("ApplicationPoint.")} · scope: ${row.scopes.joinToString("/")}",
            style = MaterialTheme.typography.labelSmall,
        )
        when (row.valueType) {
            "bool" -> Row {
                Text(if (row.value.asBoolean == true) "on" else "off")
                TextButton(onClick = {
                    onApply(row, """{"t":"bool","v":${row.value.asBoolean != true}}""")
                }) { Text(if (row.value.asBoolean == true) "Turn off" else "Turn on") }
            }
            "enum" -> Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                (row.enumVariants ?: emptyList()).forEach { variant ->
                    OutlinedButton(
                        onClick = { onApply(row, """{"t":"enum","v":"$variant"}""") },
                        enabled = row.value.asString != variant,
                    ) { Text(if (row.value.asString == variant) "● $variant" else variant) }
                }
            }
            "int", "float" -> Row {
                val isInt = row.valueType == "int"
                val cur = if (isInt) row.value.asInt?.toString() else row.value.asDouble?.toString()
                var txt by remember(row.id, row.changedAtMs) { mutableStateOf(cur ?: "") }
                OutlinedTextField(
                    value = txt,
                    onValueChange = { txt = it },
                    modifier = Modifier.height(56.dp),
                    label = {
                        val min = row.rangeMin?.toInt()
                        val max = row.rangeMax?.toInt()
                        if (min != null && max != null) Text("$min–$max") else Text("value")
                    },
                )
                TextButton(
                    enabled = txt.isNotBlank(),
                    onClick = {
                        onApply(row, if (isInt) """{"t":"int","v":${txt.toInt()}}""" else """{"t":"float","v":${txt.toDouble()}}""")
                    },
                ) { Text("Set") }
            }
            else -> Text("value: ${row.value.v}", style = MaterialTheme.typography.bodySmall)
        }
        TextButton(onClick = { onReset(row) }) { Text("Reset") }
    }
}

@Composable
private fun DiagnosticsScreen(onClose: () -> Unit) {
    var host by remember { mutableStateOf("127.0.0.1") }
    var output by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    fun run(label: String, block: () -> String?) {
        busy = true
        error = null
        output = ""
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching { block() }
            }
            busy = false
            result.onSuccess { json ->
                output = if (json.isNullOrBlank()) "(no result)" else json
            }.onFailure { error = it.message }
        }
    }

    Column(
        modifier = Modifier.fillMaxSize().padding(24.dp).verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text("Network diagnostics", style = MaterialTheme.typography.titleLarge)
            OutlinedButton(onClick = onClose) { Text("Back") }
        }
        OutlinedTextField(
            value = host,
            onValueChange = { host = it },
            label = { Text("Host / name") },
            modifier = Modifier.fillMaxWidth(),
        )
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(
                enabled = !busy,
                onClick = {
                    run("ping") {
                        val arr = org.json.JSONArray(Core.netPing(host, 3, 1500) ?: "[]")
                        (0 until arr.length()).joinToString("\n") { i ->
                            val o = arr.getJSONObject(i)
                            "ping seq=${o.getInt("seq")} from=${o.getString("from")} " +
                                "rtt=${o.getDouble("rttMs")}ms size=${o.getInt("size")}"
                        }.ifEmpty { "ping: 0/3 replies" }
                    }
                },
            ) { Text(if (busy) "…" else "Ping") }
            Button(
                enabled = !busy,
                onClick = {
                    run("trace") {
                        val arr = org.json.JSONArray(Core.netTrace(host, 12, 1500) ?: "[]")
                        (0 until arr.length()).joinToString("\n") { i ->
                            val o = arr.getJSONObject(i)
                            val from = if (o.isNull("from")) "?" else o.getString("from")
                            val note = if (o.isNull("note")) "" else " (${o.getString("note")})"
                            "hop ${o.getInt("ttl")} $from${if (o.getBoolean("reached")) " TARGET" else ""}$note"
                        }
                    }
                },
            ) { Text("Trace") }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(
                enabled = !busy,
                onClick = {
                    run("dns") {
                        val o = org.json.JSONObject(Core.netDns(host) ?: "{}")
                        "dns ${o.getString("name")} → ${o.getJSONArray("addrs").join(", ")}"
                    }
                },
            ) { Text("DNS") }
            Button(
                enabled = !busy,
                onClick = {
                    run("mdns") {
                        val arr = org.json.JSONArray(Core.netMdns("_ssh._tcp", 3000) ?: "[]")
                        (0 until arr.length()).joinToString("\n") { i ->
                            val o = arr.getJSONObject(i)
                            "mdns ${o.getString("instance")} → ${o.getString("host")}:${o.getInt("port")}"
                        }.ifEmpty { "mdns: no responders in 3s" }
                    }
                },
            ) { Text("mDNS") }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(
                enabled = !busy,
                onClick = {
                    run("scan") {
                        val arr = org.json.JSONArray(Core.netScan(host, 1, 1024, 400) ?: "[]")
                        val open = (0 until arr.length()).mapNotNull { i ->
                            val o = arr.getJSONObject(i)
                            if (o.getBoolean("open")) "${o.getInt("port")}/${o.getString("service")}" else null
                        }
                        val closed = (0 until arr.length()).count { i -> !arr.getJSONObject(i).getBoolean("open") }
                        "scan 1-1024: open=[${open.joinToString(", ")}] closed=$closed"
                    }
                },
            ) { Text("Scan 1-1024") }
            Button(
                enabled = !busy,
                onClick = {
                    run("tls") {
                        val o = org.json.JSONObject(Core.netTls(host, 443, "{}") ?: "{}")
                        "tls verified=${o.getBoolean("verified")} subject=${o.getString("subjectCn")} " +
                            "issuer=${o.getString("issuerCn")} spki=${o.getString("spkiSha256")} " +
                            "chain=${o.getInt("chainLen")}"
                    }
                },
            ) { Text("TLS :443") }
        }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        if (output.isNotEmpty()) {
            Text(
                output,
                style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
            )
        }
        HorizontalDivider(modifier = Modifier.padding(vertical = 8.dp))
        ErrorLogSection()
    }
}

/** P8-02: persisted error log viewer (newest first, code filter, clear). */
@Composable
private fun ErrorLogSection() {
    var rows by remember { mutableStateOf(listOf<Core.DiagnosticRow>()) }
    var codeFilter by remember { mutableStateOf<String?>(null) }
    var detail by remember { mutableStateOf<Core.DiagnosticRow?>(null) }
    var confirmClear by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()

    fun reload() {
        scope.launch(Dispatchers.IO) {
            val result = runCatching {
                Core.diagnosticsLogRows(filterJson = codeFilter?.let { c ->
                    org.json.JSONObject().put("code", c).toString()
                })
            }
            withContext(Dispatchers.Main) {
                result.onSuccess { rows = it }
                    .onFailure { e -> error = e.message }
            }
        }
    }
    LaunchedEffect(codeFilter) { reload() }

    Text("Persisted errors", style = MaterialTheme.typography.titleMedium)
    if (rows.isEmpty()) {
        Text("No errors recorded.", style = MaterialTheme.typography.bodySmall)
    } else {
        val codes = rows.map { it.code }.distinct().sorted()
        LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            items(codes) { c ->
                TextButton(onClick = { codeFilter = if (codeFilter == c) null else c }) {
                    Text(if (codeFilter == c) "● $c" else c)
                }
            }
        }
    }
    rows.forEach { row ->
        Column(modifier = Modifier.fillMaxWidth().clickable { detail = row }) {
            Text(
                "[${row.code}] ${row.message}",
                style = MaterialTheme.typography.bodySmall,
                maxLines = 2,
            )
            Text(
                java.text.SimpleDateFormat("MM-dd HH:mm:ss.SSS", java.util.Locale.US)
                    .format(java.util.Date(row.tsMs)),
                style = MaterialTheme.typography.labelSmall,
            )
        }
    }
    TextButton(onClick = { confirmClear = true }) { Text("Clear log") }
    error?.let { Text(it, color = MaterialTheme.colorScheme.error) }

    detail?.let { d ->
        AlertDialog(
            onDismissRequest = { detail = null },
            title = { Text("[${d.code}]") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(d.message)
                    Text("at ${java.text.SimpleDateFormat("yyyy-MM-dd HH:mm:ss.SSS", java.util.Locale.US).format(java.util.Date(d.tsMs))}", style = MaterialTheme.typography.labelSmall)
                    d.profileId?.let { Text("profile: $it", style = MaterialTheme.typography.labelSmall) }
                    d.sessionId?.let { Text("session: $it", style = MaterialTheme.typography.labelSmall) }
                    Text("id ${d.id} · ${d.category}", style = MaterialTheme.typography.labelSmall)
                }
            },
            confirmButton = { TextButton(onClick = { detail = null }) { Text("Close") } },
        )
    }
    if (confirmClear) {
        AlertDialog(
            onDismissRequest = { confirmClear = false },
            title = { Text("Clear diagnostics log?") },
            text = { Text("All ${rows.size} persisted error rows will be deleted.") },
            confirmButton = {
                TextButton(onClick = {
                    confirmClear = false
                    scope.launch(Dispatchers.IO) {
                        val r = runCatching { Core.diagnosticsClearCount() }
                        withContext(Dispatchers.Main) {
                            r.onSuccess { n -> error = "Cleared $n rows" }
                                .onFailure { e -> error = e.message }
                        }
                        reload()
                    }
                }) { Text("Clear") }
            },
            dismissButton = { TextButton(onClick = { confirmClear = false }) { Text("Cancel") } },
        )
    }
}

/**
 * P7-01: live monitor screen. Polls the composite snapshot through the core;
 * every number keeps its provenance tag (Measured/Estimated/Unavailable) and
 * `Unavailable` is shown as "—" — the UI never fabricates values (spec §11).
 */
private fun provLabel(prov: String): String = when (prov) {
    "measured" -> "measured"
    "estimated" -> "est."
    else -> "n/a"
}

@Composable
private fun provBadge(prov: String) {
    Text(
        "[${provLabel(prov)}]",
        style = MaterialTheme.typography.labelSmall,
        color = if (prov == "unavailable") MaterialTheme.colorScheme.error
        else MaterialTheme.colorScheme.primary,
    )
}

/** Ring buffer of the last N samples, rendered as a plain polyline. */
@Composable
private fun Sparkline(samples: List<Double>, label: String, unit: String, prov: String?) {
    Column {
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
            Text(label, style = MaterialTheme.typography.titleSmall)
            if (prov != null) provBadge(prov)
            val last = samples.lastOrNull()
            Text(
                if (last == null) "—" else String.format("%.1f%s", last, unit),
                style = MaterialTheme.typography.titleSmall.copy(fontFamily = FontFamily.Monospace),
            )
        }
        val line = androidx.compose.material3.MaterialTheme.colorScheme.primary
        androidx.compose.foundation.Canvas(modifier = Modifier.fillMaxWidth().height(56.dp)) {
            if (samples.size < 2) return@Canvas
            val stroke = androidx.compose.ui.graphics.drawscope.Stroke(width = 6f)
            val maxV = (samples.max() * 1.2f).coerceAtLeast(1.0)
            val step = size.width / (samples.size - 1)
            val path = androidx.compose.ui.graphics.Path()
            samples.forEachIndexed { i, v ->
                val x = i * step
                val y = size.height - (v / maxV * size.height).toFloat()
                if (i == 0) path.moveTo(x, y) else path.lineTo(x, y)
            }
            drawPath(path, color = line, style = stroke)
        }
    }
}

@Composable
private fun MonitorScreen(profileId: String, onClose: () -> Unit) {
    var snap by remember { mutableStateOf<Core.MonitorSnapshot?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    val cpuHist = remember { ArrayDeque<Double>() }
    val memHist = remember { ArrayDeque<Double>() }
    val netHist = remember { ArrayDeque<Double>() }
    var procs by remember { mutableStateOf<List<Core.ProcRow>>(emptyList()) }
    var killTarget by remember { mutableStateOf<Core.ProcRow?>(null) }
    val scope = rememberCoroutineScope()

    fun pollOnce() {
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching { Core.monitorPoll(profileId) }
            }
            result.onSuccess { raw ->
                error = null
                if (raw != null) {
                    val s = Core.parseMonitorSnapshot(raw)
                    snap = s
                    s.cpuPct?.let { m ->
                        cpuHist.addLast(m.v); if (cpuHist.size > 40) cpuHist.removeFirst()
                    }
                    s.memUsedPct?.let { m ->
                        memHist.addLast(m.v); if (memHist.size > 40) memHist.removeFirst()
                    }
                    s.netRxBps?.let { m ->
                        netHist.addLast(m.v); if (netHist.size > 40) netHist.removeFirst()
                    }
                }
            }.onFailure { e -> error = e.message }
            // Fresh procs exec every cycle (bypasses the snapshot cache on
            // purpose — a kill must be followed by post-kill state).
            runCatching {
                withContext(Dispatchers.IO) { Core.monitorProcesses(profileId) }
            }.onSuccess { raw ->
                if (raw != null) procs = Core.parseMonitorProcesses(raw)
            }.onFailure { e ->
                if (error == null) error = e.message
            }
        }
    }

    LaunchedEffect(profileId) {
        while (true) {
            pollOnce()
            kotlinx.coroutines.delay(5_000)
        }
    }

    Column(
        modifier = Modifier.fillMaxSize().padding(24.dp).verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text("Monitor", style = MaterialTheme.typography.titleLarge)
            OutlinedButton(onClick = onClose) { Text("Back") }
        }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        Sparkline(cpuHist.toList(), "CPU %", "%", snap?.cpuPct?.prov)
        Sparkline(memHist.toList(), "Memory %", "%", snap?.memUsedPct?.prov)
        Sparkline(netHist.toList(), "Net RX", " B/s", snap?.netRxBps?.prov)
        ProcessTable(procs, onKill = { killTarget = it })
        Text("Load 1: " + (snap?.load1?.let { String.format("%.2f", it.v) } ?: "—") +
            (snap?.load1?.let { " [${provLabel(it.prov)}]" } ?: ""), style = MaterialTheme.typography.bodyMedium)
        Text("Disks", style = MaterialTheme.typography.titleSmall)
        val disks = snap?.disks.orEmpty()
        if (disks.isEmpty()) {
            Text("— no disk data —", style = MaterialTheme.typography.bodySmall)
        } else {
            disks.forEach { d ->
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    Text("${d.mount} (${d.fs})", style = MaterialTheme.typography.bodySmall)
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        Text(
                            String.format("%.0f%% of %d MiB", d.capacityPct, d.totalKib / 1024),
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                        )
                        provBadge(d.prov)
                    }
                }
            }
        }
    }
    killTarget?.let { target ->
        KillConfirmDialog(target, profileId, onDismiss = { killTarget = null })
    }
}

/** Process table (PID/PPID/user/CPU%/MEM%/comm), tap a row to arm a kill. */
@Composable
private fun ProcessTable(procs: List<Core.ProcRow>, onKill: (Core.ProcRow) -> Unit) {
    Text("Processes", style = MaterialTheme.typography.titleSmall)
    if (procs.isEmpty()) {
        Text("— no process data —", style = MaterialTheme.typography.bodySmall)
        return
    }
    procs.sortedByDescending { it.cpuPct }.forEach { p ->
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clickable { onKill(p) },
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                "${p.pid}/${p.ppid} ${p.comm}",
                style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
            )
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(
                    String.format("%s %.1f%% %.1f%%", p.user, p.cpuPct, p.memPct),
                    style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                )
                provBadge(p.prov)
            }
        }
    }
}

/** Kill confirmation: TERM is destructive, so it always asks first. */
@Composable
private fun KillConfirmDialog(target: Core.ProcRow, profileId: String, onDismiss: () -> Unit) {
    val ctx = androidx.compose.ui.platform.LocalContext.current
    val scope = rememberCoroutineScope()
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Kill process?") },
        text = { Text("Send SIGTERM to PID ${target.pid} (${target.comm}) on the server?") },
        confirmButton = {
            TextButton(onClick = {
                onDismiss()
                scope.launch {
                    val result = withContext(Dispatchers.IO) {
                        runCatching { Core.monitorKill(profileId, target.pid.toInt()) }
                    }
                    Toast.makeText(
                        ctx,
                        if (result.isSuccess) "TERM sent to ${target.pid}"
                        else "kill failed: ${result.exceptionOrNull()?.message}",
                        Toast.LENGTH_SHORT,
                    ).show()
                }
            }) { Text("Kill") }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}
// ---------------------------------------------------------------------------
// P7-03: automation snippets. CRUD → tap-run flow; every run goes through
// the Rust engine (substitution, 256 KiB cap, history). Dangerous snippets
// confirm first; `${var}` placeholders are prompted per run.
// ---------------------------------------------------------------------------

@Composable
private fun AutomationScreen(profileId: String, onClose: () -> Unit) {
    var snippets by remember { mutableStateOf<List<Core.SnippetRow>>(emptyList()) }
    var history by remember { mutableStateOf<List<Core.RunRowK>>(emptyList()) }
    var tasks by remember { mutableStateOf<List<Core.TaskRow>>(emptyList()) }
    var tab by remember { mutableStateOf(0) } // 0 = snippets, 1 = history, 2 = schedules
    var error by remember { mutableStateOf<String?>(null) }
    var editing by remember { mutableStateOf<EditState?>(null) }
    var running by remember { mutableStateOf<Core.SnippetRow?>(null) }
    var deleting by remember { mutableStateOf<Core.SnippetRow?>(null) }
    var output by remember { mutableStateOf<RunOutput?>(null) }
    var scheduling by remember { mutableStateOf<Core.SnippetRow?>(null) }
    var deletingTask by remember { mutableStateOf<Core.TaskRow?>(null) }

    fun reload() {
        runCatching { Core.automationSnippets() }
            .onSuccess { raw -> if (raw != null) snippets = Core.parseAutomationSnippets(raw) }
            .onFailure { e -> error = e.message }
        runCatching { Core.automationHistory(50) }
            .onSuccess { raw -> if (raw != null) history = Core.parseAutomationHistory(raw) }
            .onFailure { e -> if (error == null) error = e.message }
        runCatching { Core.automationTasks() }
            .onSuccess { raw -> if (raw != null) tasks = Core.parseAutomationTasks(raw) }
            .onFailure { e -> if (error == null) error = e.message }
    }
    LaunchedEffect(Unit) { reload() }

    Column(
        modifier = Modifier.fillMaxSize().padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text("Automation", style = MaterialTheme.typography.titleLarge)
            OutlinedButton(onClick = onClose) { Text("Back") }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onClick = { tab = 0 }) {
                Text(if (tab == 0) "▸ Snippets" else "Snippets")
            }
            OutlinedButton(onClick = { tab = 1 }) {
                Text(if (tab == 1) "▸ History" else "History (${history.size})")
            }
            OutlinedButton(onClick = { tab = 2 }) {
                Text(if (tab == 2) "▸ Schedules" else "Schedules (${tasks.size})")
            }
        }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        if (tab == 0) {
            Button(onClick = { editing = EditState(null, "", "", false) }) { Text("New snippet") }
            snippets.forEach { s ->
                OutlinedButton(onClick = { running = s }) {
                    Text(
                        (if (s.dangerous) "⚠ " else "") + s.name +
                            if (s.variables.isNotEmpty())
                                "  (${s.variables.joinToString(", ") { "$$$it" }})" else "",
                    )
                }
            }
            ManageBar(
                snippets = snippets,
                onEdit = { editing = EditState(it, it.name, it.command, it.dangerous) },
                onDelete = { deleting = it },
            )
        } else if (tab == 1) {
            if (history.isEmpty()) {
                Text("— no runs yet —", style = MaterialTheme.typography.bodySmall)
            }
            history.forEach { r ->
                Column(modifier = Modifier.fillMaxWidth().clickable { output = RunOutput(r) }) {
                    Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                        Text(
                            "#${r.id} ${r.outcome}" + (r.exitCode?.let { " exit=$it" } ?: ""),
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                        )
                        Text(
                            "@${r.startedAtS}",
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                        )
                    }
                    if (r.output.isNotEmpty()) {
                        Text(
                            r.output.take(160),
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                            maxLines = 2,
                        )
                    }
                }
            }
        } else {
            Button(onClick = { scheduling = snippets.firstOrNull() }) { Text("New schedule") }
            if (tasks.isEmpty()) {
                Text("— no schedules —", style = MaterialTheme.typography.bodySmall)
            }
            tasks.forEach { t ->
                val snipName = snippets.firstOrNull { it.id == t.snippetId }?.name ?: "(deleted)"
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            "${if (t.enabled) "⏱" else "⏸"} $snipName every ${t.intervalS}s",
                            style = MaterialTheme.typography.bodyMedium,
                        )
                        Text(
                            "next @${t.nextRunAtS}" +
                                (t.lastRunAtS?.let { "  last @$it" } ?: "") +
                                if (t.allowScheduledDangerous) "  ⚠ auto-dangerous" else "",
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                        )
                    }
                    TextButton(onClick = { deletingTask = t }) { Text("Remove") }
                }
            }
        }
    }

    editing?.let { state ->
        SnippetEditDialog(
            state = state,
            onSave = { name, command, dangerous ->
                editing = null
                val body = org.json.JSONObject()
                    .put("name", name).put("command", command)
                    .put("variables", org.json.JSONArray(varsIn(command)))
                    .put("tags", org.json.JSONArray())
                    .put("dangerous", dangerous)
                state.existing?.id?.let { body.put("id", it) }
                runCatching { Core.automationSnippetSave(body.toString()) }
                    .onSuccess { reload() }
                    .onFailure { e -> error = e.message }
            },
            onDismiss = { editing = null },
        )
    }

    deleting?.let { target ->
        AlertDialog(
            onDismissRequest = { deleting = null },
            title = { Text("Delete snippet?") },
            text = { Text("Remove \"${target.name}\"? History rows are kept.") },
            confirmButton = {
                TextButton(onClick = {
                    deleting = null
                    target.id?.let { id ->
                        runCatching { Core.automationSnippetDelete(id) }
                            .onSuccess { reload() }
                            .onFailure { e -> error = e.message }
                    }
                }) { Text("Delete") }
            },
            dismissButton = { TextButton(onClick = { deleting = null }) { Text("Cancel") } },
        )
    }

    running?.let { target ->
        SnippetRunDialog(
            snippet = target,
            profileId = profileId,
            onDone = { err ->
                running = null
                err?.let { error = it }
                reload()
            },
            onDismiss = { running = null },
        )
    }

    output?.let { r ->
        AlertDialog(
            onDismissRequest = { output = null },
            title = { Text("Run #${r.row.id} — ${r.row.outcome}") },
            text = {
                Column {
                    Text(
                        "exit " + (r.row.exitCode?.toString() ?: "—") +
                            if (r.row.truncated) "  (output truncated)" else "",
                        style = MaterialTheme.typography.bodySmall,
                    )
                    Text(
                        r.row.output,
                        style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                    )
                }
            },
            confirmButton = { TextButton(onClick = { output = null }) { Text("Close") } },
        )
    }

    scheduling?.let { target ->
        ScheduleDialog(
            snippet = target,
            onSave = { intervalS, allowDangerous ->
                scheduling = null
                val body = org.json.JSONObject()
                    .put("snippetId", target.id)
                    .put("profileId", profileId)
                    .put("intervalS", intervalS)
                    .put("enabled", true)
                    .put("allowScheduledDangerous", allowDangerous)
                runCatching { Core.automationTaskSave(body.toString()) }
                    .onSuccess { reload() }
                    .onFailure { e -> error = e.message }
            },
            onDismiss = { scheduling = null },
        )
    }

    deletingTask?.let { t ->
        AlertDialog(
            onDismissRequest = { deletingTask = null },
            title = { Text("Remove schedule?") },
            text = { Text("Stop scheduling this snippet? Snippets and history are kept.") },
            confirmButton = {
                TextButton(onClick = {
                    deletingTask = null
                    t.id?.let { id ->
                        runCatching { Core.automationTaskDelete(id) }
                            .onSuccess { reload() }
                            .onFailure { e -> error = e.message }
                    }
                }) { Text("Remove") }
            },
            dismissButton = { TextButton(onClick = { deletingTask = null }) { Text("Cancel") } },
        )
    }
}

/** Edit/delete strip: pick a snippet, then act on it. */
@Composable
private fun ManageBar(
    snippets: List<Core.SnippetRow>,
    onEdit: (Core.SnippetRow) -> Unit,
    onDelete: (Core.SnippetRow) -> Unit,
) {
    var selected by remember { mutableStateOf<Core.SnippetRow?>(null) }
    if (snippets.isEmpty()) return
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        OutlinedButton(onClick = {
            val idx = snippets.indexOf(selected)
            selected = snippets[(idx + 1).mod(snippets.size)]
        }) { Text("Manage: ${selected?.name ?: "…"}") }
        selected?.let { s ->
            TextButton(onClick = { onEdit(s) }) { Text("Edit") }
            TextButton(onClick = { onDelete(s) }) { Text("Delete") }
        }
    }
}

/** Edit dialog state; `existing != null` means update that snippet. */
private data class EditState(
    val existing: Core.SnippetRow?,
    val name: String,
    val command: String,
    val dangerous: Boolean,
)

/** Output of one run, shown in the history detail dialog. */
private data class RunOutput(val row: Core.RunRowK)

/** Extracts `${var}` names from a command template. */
private fun varsIn(command: String): List<String> {
    val re = Regex("\\$\\{([A-Za-z_][A-Za-z0-9_]*)\\}")
    return re.findAll(command).map { it.groupValues[1] }.distinct().toList()
}

@Composable
private fun SnippetEditDialog(
    state: EditState,
    onSave: (name: String, command: String, dangerous: Boolean) -> Unit,
    onDismiss: () -> Unit,
) {
    var name by remember { mutableStateOf(state.name) }
    var command by remember { mutableStateOf(state.command) }
    var dangerous by remember { mutableStateOf(state.dangerous) }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (state.existing == null) "New snippet" else "Edit snippet") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(value = name, onValueChange = { name = it }, label = { Text("Name") })
                OutlinedTextField(
                    value = command,
                    onValueChange = { command = it },
                    label = { Text("Command (\${var} supported)") },
                    modifier = Modifier.height(120.dp),
                )
                val vars = varsIn(command)
                if (vars.isNotEmpty()) {
                    Text("Variables: ${vars.joinToString(", ")}", style = MaterialTheme.typography.bodySmall)
                }
                TextButton(onClick = { dangerous = !dangerous }) {
                    Text(if (dangerous) "⚠ Dangerous: ON" else "Dangerous: off")
                }
            }
        },
        confirmButton = {
            TextButton(
                onClick = { onSave(name, command, dangerous) },
                enabled = name.isNotBlank() && command.isNotBlank(),
            ) { Text("Save") }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}

/** Run flow: variable prompt (if any) → dangerous confirm → execute. */
@Composable
private fun SnippetRunDialog(
    snippet: Core.SnippetRow,
    profileId: String,
    onDone: (String?) -> Unit,
    onDismiss: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val ctx = androidx.compose.ui.platform.LocalContext.current
    var values by remember { mutableStateOf(snippet.variables.associateWith { "" }) }
    var confirmed by remember { mutableStateOf(!snippet.dangerous && snippet.variables.isEmpty()) }
    var busy by remember { mutableStateOf(false) }

    AlertDialog(
        onDismissRequest = { if (!busy) onDismiss() },
        title = {
            Text(
                when {
                    busy -> "Running…"
                    !confirmed && snippet.variables.isNotEmpty() -> "Variables for \"${snippet.name}\""
                    else -> "Run \"${snippet.name}\"?"
                },
            )
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (!confirmed) {
                    snippet.variables.forEach { v ->
                        OutlinedTextField(
                            value = values[v] ?: "",
                            onValueChange = { values = values + (v to it) },
                            label = { Text(v) },
                        )
                    }
                    if (snippet.dangerous) {
                        Text(
                            "⚠ This snippet is marked dangerous.",
                            color = MaterialTheme.colorScheme.error,
                        )
                    }
                } else {
                    Text("Command:", style = MaterialTheme.typography.bodySmall)
                    Text(
                        snippet.command,
                        style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                    )
                    if (snippet.variables.isNotEmpty()) {
                        Text(
                            snippet.variables.joinToString(", ") { "$it=${values[it] ?: ""}" },
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                    if (snippet.dangerous) {
                        Text(
                            "⚠ Marked dangerous — confirm to run.",
                            color = MaterialTheme.colorScheme.error,
                        )
                    }
                }
            }
        },
        confirmButton = {
            if (!confirmed) {
                TextButton(
                    onClick = { confirmed = true },
                    enabled = snippet.variables.all { values[it]?.isNotBlank() == true },
                ) { Text("Continue") }
            } else {
                TextButton(
                    onClick = {
                        busy = true
                        scope.launch {
                            val varsJson = org.json.JSONObject().apply {
                                values.forEach { (k, v) -> put(k, v) }
                            }.toString()
                            val result = withContext(Dispatchers.IO) {
                                runCatching {
                                    Core.automationRun(profileId, snippet.id ?: "", varsJson, true)
                                }
                            }
                            busy = false
                            result.onSuccess { raw ->
                                if (raw != null) {
                                    val o = org.json.JSONObject(raw)
                                    Toast.makeText(
                                        ctx,
                                        "done exit=${o.opt("exitCode")}" +
                                            if (o.optBoolean("truncated")) " (truncated)" else "",
                                        Toast.LENGTH_SHORT,
                                    ).show()
                                }
                                onDone(null)
                            }.onFailure { e -> onDone(e.message) }
                        }
                    },
                    enabled = !busy,
                ) { Text("Run") }
            }
        },
        dismissButton = {
            TextButton(onClick = { if (!busy) onDismiss() }) { Text("Cancel") }
        },
    )
}

/** Schedule flow: interval + dangerous toggle → automationTaskSave. */
@Composable
private fun ScheduleDialog(
    snippet: Core.SnippetRow,
    onSave: (intervalS: Long, allowDangerous: Boolean) -> Unit,
    onDismiss: () -> Unit,
) {
    var interval by remember { mutableStateOf("300") }
    var allowDangerous by remember { mutableStateOf(false) }
    val intervalS = interval.toLongOrNull()
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Schedule \"${snippet.name}\"") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    value = interval,
                    onValueChange = { interval = it },
                    label = { Text("Interval (seconds, ≥ 1)") },
                )
                Text(
                    "Runs on this profile while the app is alive. Missed periods " +
                        "run once when the app resumes — never stacked. Snippets " +
                        "with \${var} prompts cannot run scheduled.",
                    style = MaterialTheme.typography.bodySmall,
                )
                if (snippet.dangerous) {
                    TextButton(onClick = { allowDangerous = !allowDangerous }) {
                        Text(
                            if (allowDangerous) "⚠ Run dangerous unattended: ON"
                            else "⚠ Dangerous — scheduled runs will be skipped",
                            color = if (allowDangerous) MaterialTheme.colorScheme.error
                            else MaterialTheme.colorScheme.onSurface,
                        )
                    }
                }
            }
        },
        confirmButton = {
            TextButton(
                onClick = { onSave(intervalS ?: 0L, allowDangerous) },
                enabled = (intervalS ?: 0L) >= 1 && (!snippet.dangerous || allowDangerous),
            ) { Text("Schedule") }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}
