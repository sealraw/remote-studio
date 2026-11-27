package dev.remotestudio.core

import android.graphics.Bitmap
import android.graphics.Canvas

/**
 * VNC viewer: renders the core RGBA framebuffer into a Bitmap and routes
 * touch/key input through the core JNI surface. All protocol work lives in
 * Rust (`vnc-engine` + `remote-studio-core`); this class is pure Android
 * rendering + input mapping.
 *
 * Frame flow: [renderFrame] pulls the real framebuffer snapshot via
 * `Core.vncFrame` (RGBA8888, row-major) into a Bitmap — the UI draws it in
 * `onDraw`. Pointer/key/cut events map through [Viewport] logic mirrored
 * from desktop-renderer (scale/pan are LOCAL transforms, never sent to the
 * server).
 */
class VncViewer(private val core: Core) {

    /** Local pinch-zoom state (mirrors desktop-renderer::Viewport semantics). */
    var scale: Float = 1.0f
        private set
    var panX: Float = 0f
        private set
    var panY: Float = 0f
        private set

    /** Cached decoded framebuffer; replaced by [renderFrame]. */
    var bitmap: Bitmap? = null
        private set
    var frameWidth: Int = 0
        private set
    var frameHeight: Int = 0
        private set

    /** Trackpad-mode virtual cursor (framebuffer coords). */
    private var cursorX: Int = 0
    private var cursorY: Int = 0
    private var heldMask: Int = 0

    var sessionId: String? = null
        private set

    /** Connects via the core (real dial + handshake). Returns session id. */
    fun connect(profileId: String): String {
        val sid = core.vncConnect(profileId)
            ?: throw IllegalStateException("vncConnect failed (see core exception)")
        sessionId = sid
        // Seed the trackpad cursor at the framebuffer center.
        readSize()?.let { (w, h) ->
            cursorX = w / 2
            cursorY = h / 2
        }
        return sid
    }

    private fun readSize(): Pair<Int, Int>? {
        val json = core.vncSize(sessionId ?: return null) ?: return null
        // Minimal parse of {"w":N,"h":M} — no JSON lib dependency here.
        val w = json.substringAfter("\"w\":").substringBefore(']').substringBefore(',').trim().toIntOrNull() ?: return null
        val h = json.substringAfter("\"h\":").substringBefore('}').trim().toIntOrNull() ?: return null
        return w to h
    }

    /**
     * Pulls one real framebuffer snapshot and decodes it into the Bitmap.
     * Returns true when a frame was available.
     */
    fun renderFrame(): Boolean {
        val sid = sessionId ?: return false
        val fb = core.vncFrame(sid) ?: return false
        val (w, h) = readSize() ?: return false
        val expected = w * h * 4
        if (fb.size < expected) return false
        val bm = bitmap?.takeIf { it.width == w && it.height == h && !it.isRecycled }
            ?: Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        bm.copyPixelsFromBuffer(java.nio.ByteBuffer.wrap(fb))
        bitmap = bm
        frameWidth = w
        frameHeight = h
        return true
    }

    /** Draws the current bitmap into [canvas] honoring scale/pan. */
    fun draw(canvas: Canvas) {
        val bm = bitmap ?: return
        canvas.save()
        canvas.scale(scale, scale)
        canvas.drawBitmap(bm, -panX, -panY, null)
        canvas.restore()
    }

    /** Pinch zoom keeping the focal point stationary (screen coords). */
    fun pinch(factor: Float, sx: Float, sy: Float) {
        val old = scale
        val new = (old * factor).coerceIn(1.0f, 8.0f)
        if (old == new) return
        val fx = panX + sx / old
        val fy = panY + sy / old
        scale = new
        panX = (fx - sx / new).coerceAtLeast(0f)
        panY = (fy - sy / new).coerceAtLeast(0f)
        val maxPanX = (frameWidth - viewWidth / new).coerceAtLeast(0f)
        val maxPanY = (frameHeight - viewHeight / new).coerceAtLeast(0f)
        panX = panX.coerceAtMost(maxPanX)
        panY = panY.coerceAtMost(maxPanY)
    }

    /** Visible view size (set by the owning View on layout). */
    var viewWidth: Float = 0f
    var viewHeight: Float = 0f

    /** Pans by screen-space delta, clamped to framebuffer bounds. */
    fun pan(dx: Float, dy: Float) {
        if (frameWidth == 0) return
        panX = (panX + dx / scale).coerceIn(
            0f,
            (frameWidth - viewWidth / scale).coerceAtLeast(0f),
        )
        panY = (panY + dy / scale).coerceIn(
            0f,
            (frameHeight - viewHeight / scale).coerceAtLeast(0f),
        )
    }

    /** Screen point → framebuffer point (through the local transform). */
    fun toFramebuffer(sx: Float, sy: Float): Pair<Int, Int> {
        val fx = (panX + sx / scale).toInt().coerceIn(0, (frameWidth - 1).coerceAtLeast(0))
        val fy = (panY + sy / scale).toInt().coerceIn(0, (frameHeight - 1).coerceAtLeast(0))
        return fx to fy
    }

    // ---- Direct mode ----

    /** Direct tap: absolute press+release at the mapped point. */
    fun directTap(sx: Float, sy: Float) {
        val sid = sessionId ?: return
        val (fx, fy) = toFramebuffer(sx, sy)
        core.vncPointer(sid, 1, fx, fy)
        core.vncPointer(sid, 0, fx, fy)
    }

    // ---- Trackpad mode ----

    /** One-finger drag: relative cursor move (fb px per screen px). */
    fun trackpadDrag(dx: Float, dy: Float, sensitivity: Float = 1.0f) {
        val sid = sessionId ?: return
        if (frameWidth == 0) return
        cursorX = (cursorX + (dx * sensitivity).toInt()).coerceIn(0, frameWidth - 1)
        cursorY = (cursorY + (dy * sensitivity).toInt()).coerceIn(0, frameHeight - 1)
        core.vncPointer(sid, heldMask, cursorX, cursorY)
    }

    /** Tap: left click at the cursor. */
    fun trackpadTap() {
        val sid = sessionId ?: return
        heldMask = heldMask or MASK_LEFT
        core.vncPointer(sid, heldMask, cursorX, cursorY)
        heldMask = heldMask and MASK_LEFT.inv()
        core.vncPointer(sid, heldMask, cursorX, cursorY)
    }

    /** Two-finger tap: right click at the cursor. */
    fun trackpadRightTap() {
        val sid = sessionId ?: return
        heldMask = heldMask or MASK_RIGHT
        core.vncPointer(sid, heldMask, cursorX, cursorY)
        heldMask = heldMask and MASK_RIGHT.inv()
        core.vncPointer(sid, heldMask, cursorX, cursorY)
    }

    /** Two-finger scroll: positive = up (away), negative = down. */
    fun trackpadScroll(steps: Int) {
        val sid = sessionId ?: return
        repeat(kotlin.math.abs(steps)) {
            val mask = if (steps > 0) MASK_WHEEL_UP else MASK_WHEEL_DOWN
            heldMask = heldMask or mask
            core.vncPointer(sid, heldMask, cursorX, cursorY)
            heldMask = heldMask and mask.inv()
            core.vncPointer(sid, heldMask, cursorX, cursorY)
        }
    }

    // ---- Keyboard ----

    /** Key press+release by name (arrows/F1-12/modifiers) or single char. */
    fun tapKey(nameOrChar: String): Boolean {
        val sid = sessionId ?: return false
        val keysym = keysymFor(nameOrChar) ?: return false
        core.vncKey(sid, true, keysym)
        core.vncKey(sid, false, keysym)
        return true
    }

    /** Sends clipboard text to the remote server (real ClientCutText). */
    fun sendCutText(text: String) {
        val sid = sessionId ?: return
        core.vncCut(sid, text)
    }

    /** Real teardown: session close on the core side. */
    fun close() {
        sessionId?.let { core.vncClose(it) }
        sessionId = null
        bitmap?.recycle()
        bitmap = null
    }

    companion object {
        const val MASK_LEFT: Int = 1
        const val MASK_MIDDLE: Int = 2
        const val MASK_RIGHT: Int = 4
        const val MASK_WHEEL_UP: Int = 8
        const val MASK_WHEEL_DOWN: Int = 16

        /** Named keys (X keysyms; mirrors desktop-renderer::keysym_for_key). */
        val NAMED: Map<String, Int> = mapOf(
            "BackSpace" to 0xFF08, "Tab" to 0xFF09, "Return" to 0xFF0D,
            "Enter" to 0xFF0D, "Escape" to 0xFF1B, "Insert" to 0xFF63,
            "Delete" to 0xFFFF, "Home" to 0xFF50, "End" to 0xFF57,
            "PageUp" to 0xFF55, "PageDown" to 0xFF56,
            "Left" to 0xFF51, "Up" to 0xFF52, "Right" to 0xFF53, "Down" to 0xFF54,
            "F1" to 0xFFBE, "F2" to 0xFFBF, "F3" to 0xFFC0, "F4" to 0xFFC1,
            "F5" to 0xFFC2, "F6" to 0xFFC3, "F7" to 0xFFC4, "F8" to 0xFFC5,
            "F9" to 0xFFC6, "F10" to 0xFFC7, "F11" to 0xFFC8, "F12" to 0xFFC9,
            "Shift_L" to 0xFFE1, "Shift_R" to 0xFFE2,
            "Control_L" to 0xFFE3, "Control_R" to 0xFFE4,
            "Meta_L" to 0xFFE7, "Meta_R" to 0xFFE8,
            "Alt_L" to 0xFFE9, "Alt_R" to 0xFFEA,
        )

        /** Resolves a key name or single character to its X keysym. */
        fun keysymFor(nameOrChar: String): Int? {
            NAMED[nameOrChar]?.let { return it }
            if (nameOrChar.length != 1) return null
            val cp = nameOrChar[0].code
            return when {
                cp in 0x20..0x7E -> cp                       // ASCII printable
                cp in 0xA0..0xFF -> 0x0100 + (cp - 0xA0)     // Latin-1 supplement
                else -> null
            }
        }
    }
}
