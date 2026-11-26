package dev.remotestudio.app

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import dev.remotestudio.core.Core

/**
 * Phase-1 shell: proves the Rust core loads, initializes against app storage,
 * and answers real calls (version, settings) through the JNI bridge.
 * UI grows with P2 transports; no fake screens (real implementation only).
 */
class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        Core.init(getExternalFilesDir(null)?.absolutePath ?: filesDir.absolutePath)
        setContent {
            MaterialTheme {
                ShellScreen()
            }
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        Core.close()
    }
}

@Composable
private fun ShellScreen() {
    var version by remember { mutableStateOf("…") }
    var fontSize by remember { mutableStateOf("…") }
    var vault by remember { mutableStateOf("…") }

    LaunchedEffect(Unit) {
        version = runCatching { Core.coreVersion() }.getOrElse { "error: ${it.message}" }
        fontSize = runCatching {
            val raw = Core.settingsGet("terminal.font.size")
            raw ?: "null"
        }.getOrElse { "error: ${it.message}" }
        vault = runCatching {
            when (Core.vaultStatus()) {
                0 -> "uninitialized"
                1 -> "unlocked"
                2 -> "locked"
                else -> "unknown"
            }
        }.getOrElse { "error: ${it.message}" }
    }

    Column(
        modifier = Modifier.fillMaxSize().padding(24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
        horizontalAlignment = Alignment.Start,
    ) {
        Text("Remote Studio — Phase 1 shell", style = MaterialTheme.typography.titleLarge)
        Text("core version: $version")
        Text("terminal.font.size: $fontSize")
        Text("vault: $vault")
    }
}
