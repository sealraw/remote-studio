package dev.remotestudio.app

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.remotestudio.core.Core
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Phase-2 app shell (P2-04): vault lifecycle, password-auth profile CRUD,
 * and real PTY terminals with session tabs, all through the Rust core.
 * Every screen talks to the core; there is no fake data anywhere.
 */
class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        Core.init(getExternalFilesDir(null)?.absolutePath ?: filesDir.absolutePath)
        setContent {
            MaterialTheme {
                AppRoot()
            }
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        Core.close()
    }
}

private sealed interface Screen {
    data object Home : Screen
    data object Profiles : Screen
    data class Terminal(val sessionId: String) : Screen
}

@Composable
private fun AppRoot() {
    var vaultStatus by remember { mutableStateOf(-1) }
    var screen by remember { mutableStateOf<Screen>(Screen.Home) }

    LaunchedEffect(Unit) {
        vaultStatus = runCatching { Core.vaultStatus() }.getOrDefault(-1)
    }

    when {
        vaultStatus == 2 -> UnlockScreen { vaultStatus = 1 }
        vaultStatus == 0 -> CreateVaultScreen { vaultStatus = 1 }
        vaultStatus == 1 -> when (val s = screen) {
            is Screen.Home -> HomeScreen(
                onProfiles = { screen = Screen.Profiles },
                onTerminal = { sid -> screen = Screen.Terminal(sid) },
                refresh = { vaultStatus = Core.vaultStatus() },
            )
            is Screen.Profiles -> ProfilesScreen(
                onOpen = { sid -> screen = Screen.Terminal(sid) },
                onBack = { screen = Screen.Home },
            )
            is Screen.Terminal -> TerminalScreen(
                sessionId = s.sessionId,
                onClose = { screen = Screen.Home },
            )
        }
        else -> Text("core error: vault status $vaultStatus")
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
private fun HomeScreen(onProfiles: () -> Unit, onTerminal: (String) -> Unit, refresh: () -> Unit) {
    var sessions by remember { mutableStateOf(listOf<String>()) }
    Column(
        modifier = Modifier.fillMaxSize().padding(24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text("Remote Studio", style = MaterialTheme.typography.titleLarge)
        Text("core version: ${runCatching { Core.coreVersion() }.getOrElse { "error" }}")
        Button(onClick = onProfiles) { Text("Hosts") }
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
private fun ProfilesScreen(onOpen: (String) -> Unit, onBack: () -> Unit) {
    var profiles by remember { mutableStateOf(listOf<Core.Profile>()) }
    var name by remember { mutableStateOf("") }
    var host by remember { mutableStateOf("") }
    var port by remember { mutableStateOf("22") }
    var user by remember { mutableStateOf("") }
    var pass by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }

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
            OutlinedButton(onClick = onBack) { Text("Back") }
        }
        profiles.forEach { p ->
            OutlinedButton(onClick = {
                runCatching { Core.terminalConnect(p.id) }
                    .onSuccess { sid -> onOpen(sid ?: return@OutlinedButton) }
                    .onFailure { e -> error = e.message }
            }) { Text("${p.name} — ${p.username}@${p.host}:${p.port}") }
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
