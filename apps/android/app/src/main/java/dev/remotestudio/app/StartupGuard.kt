package dev.remotestudio.app

import android.content.Context
import android.os.Build
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import java.io.File
import java.time.Instant

/**
 * v0.10.1 crash-safe startup (known gap: on-device runtime was never
 * verified before v0.10.0 shipped).
 *
 * Every step that can kill the process before the first frame is guarded:
 * native library load, core init (db migrations + vault open), notification
 * channel, permission request, and the Activity lifecycle calls that touch
 * the core afterwards. Each captured failure is
 *  - appended to filesDir/crash.log (survives the process; screenshotable
 *    via a file manager or `adb shell cat`),
 *  - rendered on a plain Compose error screen with exception class,
 *    message, and a trimmed stack trace, selectable for copy/paste.
 *
 * A default-thread uncaught-exception hook also records anything past
 * first frame to crash.log before delegating to the platform handler.
 */
object StartupGuard {
    /** One failed startup step: label + the captured Throwable. */
    class Step(val name: String, val error: Throwable)

    @Volatile private var appContext: Context? = null
    @Volatile private var failures: List<Step> = emptyList()
    @Volatile private var previousHandler: Thread.UncaughtExceptionHandler? = null

    /** Installs the uncaught-exception recorder; call once in onCreate. */
    fun install(context: Context) {
        appContext = context.applicationContext
        if (previousHandler != null) return
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        previousHandler = previous
        Thread.setDefaultUncaughtExceptionHandler { thread, error ->
            appendToLog(
                "UNCAUGHT on ${thread.name}: ${error.javaClass.name}: ${error.message}\n" +
                    trace(error),
            )
            previous?.uncaughtException(thread, error)
        }
    }

    /** Runs `steps` in order; first Throwable stops the sequence (later
     *  steps depend on earlier ones) and is recorded, not rethrown. */
    fun run(context: Context, vararg steps: Pair<String, () -> Unit>): Boolean {
        install(context)
        failures = emptyList()
        for ((name, block) in steps) {
            println("RS: step start: $name")
            try {
                block()
            } catch (t: Throwable) {
                println("RS: step FAIL: $name -> ${t.javaClass.name}: ${t.message}")
                record(Step(name, t))
                return false
            }
            println("RS: step ok: $name")
        }
        println("RS: all steps ok")
        return true
    }

    /** Guards non-critical touches of the core after startup. */
    fun safe(name: String, block: () -> Unit) {
        try {
            block()
        } catch (t: Throwable) {
            record(Step(name, t))
        }
    }

    /** Appends a failed step to the in-memory report + crash.log. */
    private fun record(step: Step) {
        failures = failures + step
        appendToLog("startup step failed: ${step.name}\n${step.error}")
    }

    fun failed(): Boolean = failures.isNotEmpty()

    /** Trimmed report shown on the error screen and written to crash.log. */
    fun report(): String {
        val ctx = appContext
        val header = buildString {
            append("Remote Studio ${versionName(ctx)} startup failure")
            append("\ndevice: android ${Build.VERSION.RELEASE} (API ${Build.VERSION.SDK_INT})")
            append(", abi ${Build.SUPPORTED_ABIS.firstOrNull() ?: "?"}")
            append(", ${Build.MANUFACTURER} ${Build.MODEL}")
            append("\nsteps failed: ${failures.size}")
        }
        val body = failures.mapIndexed { i, f ->
            "\n\n[${i + 1}] step: ${f.name}\n${f.error.javaClass.name}: ${f.error.message}\n${trace(f.error, 12)}"
        }.joinToString("")
        // v0.10.3: the Rust-side substep trace (dataDir/init.log) — shows
        // exactly which init component failed and with what error.
        val initLog = ctx?.let { readInitLog(it) } ?: ""
        val initSection = if (initLog.isNotEmpty()) "\n\n--- init.log ---\n$initLog" else ""
        return header + body + initSection
    }

    /** Full contents of filesDir/init.log (Rust init substep trace). */
    fun readInitLog(ctx: Context): String = try {
        File(ctx.filesDir, "init.log").readText().take(4000)
    } catch (_: Throwable) {
        ""
    }

    private fun appendToLog(text: String) {
        val ctx = appContext ?: return
        try {
            File(ctx.filesDir, "crash.log").appendText(
                "---- ${Instant.now()} ----\n$text\n\n",
            )
        } catch (_: Throwable) {
            // Last-resort diagnostics must never crash the crash reporter.
        }
    }

    private fun versionName(ctx: Context?): String = try {
        val info = ctx?.packageManager?.getPackageInfo(ctx.packageName, 0)
        "${info?.versionName ?: "?"} (${info?.longVersionCode ?: 0})"
    } catch (_: Throwable) {
        "?"
    }

    private fun trace(t: Throwable, max: Int = 8): String =
        t.stackTrace.take(max).joinToString("\n") { "  at $it" } +
            if (t.stackTrace.size > max) "\n  … (${t.stackTrace.size - max} more)" else ""

    // Error screen: plain Material3, no theme/core dependency — it renders
    // even when AppTheme's settings reads fail. Text is selectable so the
    // user can copy the report; crash.log holds the same content.
    @Composable
    fun StartupErrorScreen(onRetry: () -> Unit) {
        val report = remember { report() }
        Column(
            modifier = Modifier
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                "Remote Studio failed to start",
                style = MaterialTheme.typography.titleLarge,
                color = MaterialTheme.colorScheme.error,
            )
            Text(
                "The failure was recorded to files/crash.log on this device. " +
                    "Screenshot this screen or copy the text and send it to support.",
                style = MaterialTheme.typography.bodyMedium,
            )
            SelectionContainer {
                Text(report, style = MaterialTheme.typography.bodySmall)
            }
            Spacer(Modifier.height(4.dp))
            Button(onClick = onRetry) { Text("Retry startup") }
        }
    }
}
