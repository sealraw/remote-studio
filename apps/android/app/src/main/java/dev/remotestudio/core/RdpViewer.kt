package dev.remotestudio.core

import android.graphics.Bitmap
import android.graphics.Canvas

/**
 * RDP viewer: renders the core RGBA framebuffer into a Bitmap and routes
 * touch/key input through the core JNI surface. All protocol work lives in
 * Rust (`rdp-engine` + `remote-studio-core`); this class is pure Android
 * rendering + input mapping.
 *
 * Frame flow: [renderFrame] pulls the real composited snapshot via
 * `Core.rdpFrame` (RGBA8888, row-major) into a Bitmap — the UI draws it in
 * `onDraw`. Pointer events reuse the VNC button-mask encoding (bit 0x01 left,
 * 0x02 right, 0x04 middle; the core maps it to RDP button events). Key events
 * use ANDROID keycodes (`rdpKey` → XT scancode table, D-030); unmapped
 * keycodes are an honest no-op in the core. Arbitrary text goes through the
 * Unicode path (`rdpCut`), not per-keysym guessing.
 */
class RdpViewer(private val core: Core) {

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

    /** Connects via the core (real dial + X.224 + TLS + IronRDP handshake). */
    fun connect(profileId: String): String {
        val sid = core.rdpConnect(profileId)
            ?: throw IllegalStateException("rdpConnect failed (see core exception)")
        sessionId = sid
        // Seed the trackpad cursor at the framebuffer center.
        readSize()?.let { (w, h) ->
            cursorX = w / 2
            cursorY = h / 2
        }
        return sid
    }

    private fun readSize(): Pair<Int, Int>? {
        val json = core.rdpSize(sessionId ?: return null) ?: return null
        // Minimal parse of {"w":N,"h":M} — no JSON lib dependency here.
        val w = json.substringAfter("\"w\":").substringBefore(']').substringBefore(',').trim().toIntOrNull() ?: return null
        val h = json.substringAfter("\"h\":").substringBefore('}').trim().toIntOrNull() ?: return null
        return w to h
    }

    /**
     * Pulls one real composited snapshot and decodes it into the Bitmap.
     * Returns true when a frame was available.
     */
    fun renderFrame(): Boolean {
        val sid = sessionId ?: return false
        val fb = core.rdpFrame(sid) ?: return false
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
        core.rdpPointer(sid, 1, fx, fy)
        core.rdpPointer(sid, 0, fx, fy)
    }

    // ---- Trackpad mode ----

    /** One-finger drag: relative cursor move (fb px per screen px). */
    fun trackpadDrag(dx: Float, dy: Float, sensitivity: Float = 1.0f) {
        val sid = sessionId ?: return
        if (frameWidth == 0) return
        cursorX = (cursorX + (dx * sensitivity).toInt()).coerceIn(0, frameWidth - 1)
        cursorY = (cursorY + (dy * sensitivity).toInt()).coerceIn(0, frameHeight - 1)
        core.rdpPointer(sid, heldMask, cursorX, cursorY)
    }

    /** Tap: left click at the cursor. */
    fun trackpadTap() {
        val sid = sessionId ?: return
        heldMask = heldMask or MASK_LEFT
        core.rdpPointer(sid, heldMask, cursorX, cursorY)
        heldMask = heldMask and MASK_LEFT.inv()
        core.rdpPointer(sid, heldMask, cursorX, cursorY)
    }

    /** Two-finger tap: right click at the cursor. */
    fun trackpadRightTap() {
        val sid = sessionId ?: return
        heldMask = heldMask or MASK_RIGHT
        core.rdpPointer(sid, heldMask, cursorX, cursorY)
        heldMask = heldMask and MASK_RIGHT.inv()
        core.rdpPointer(sid, heldMask, cursorX, cursorY)
    }

    // ---- Keyboard ----

    /**
     * Key press+release by name (ANDROID keycode constants; unmapped → no-op)
     * or single char (Unicode path — real text, not scancode guessing).
     */
    fun tapKey(nameOrChar: String): Boolean {
        val sid = sessionId ?: return false
        if (nameOrChar.length == 1) {
            core.rdpCut(sid, nameOrChar)
            return true
        }
        val keycode = keycodeFor(nameOrChar) ?: return false
        core.rdpKey(sid, keycode, true)
        core.rdpKey(sid, keycode, false)
        return true
    }

    /** Sends text via the Unicode input path (per-char press+release). */
    fun sendText(text: String) {
        val sid = sessionId ?: return
        core.rdpCut(sid, text)
    }

    /** Local clipboard → remote session (clipboard sync out, P5-04). */
    fun copyLocalToRemote(text: String) {
        val sid = sessionId ?: return
        core.rdpClipSet(sid, text)
    }

    /**
     * Remote session clipboard → local (P5-04). Blocks up to [timeoutMs]
     * waiting for the server's FormatDataResponse; `null` on timeout.
     */
    fun pasteRemoteClipboard(timeoutMs: Long = 3000): String? {
        val sid = sessionId ?: return null
        return core.rdpClipGet(sid, timeoutMs)
    }

    /** Real teardown: session close on the core side. */
    fun close() {
        sessionId?.let { core.rdpClose(it) }
        sessionId = null
        bitmap?.recycle()
        bitmap = null
    }

    companion object {
        const val MASK_LEFT: Int = 1
        const val MASK_RIGHT: Int = 2
        const val MASK_MIDDLE: Int = 4

        /**
         * Named keys → ANDROID keycodes (KeyEvent.KEYCODE_*). The core maps
         * these through the XT scancode table (D-030); unmapped codes are
         * dropped by the core (honest no-op), never guessed.
         */
        val NAMED: Map<String, Int> = mapOf(
            "BackSpace" to 67,   // KEYCODE_DEL
            "Tab" to 61,         // KEYCODE_TAB
            "Return" to 66,      // KEYCODE_ENTER
            "Enter" to 66,
            "Escape" to 111,     // KEYCODE_ESCAPE
            "Insert" to 124,     // KEYCODE_INSERT
            "Delete" to 112,     // KEYCODE_FORWARD_DEL
            "Home" to 122,       // KEYCODE_MOVE_HOME
            "End" to 123,        // KEYCODE_MOVE_END
            "PageUp" to 92,      // KEYCODE_PAGE_UP
            "PageDown" to 93,    // KEYCODE_PAGE_DOWN
            "Left" to 21,        // KEYCODE_DPAD_LEFT
            "Up" to 19,          // KEYCODE_DPAD_UP
            "Right" to 22,       // KEYCODE_DPAD_RIGHT
            "Down" to 20,        // KEYCODE_DPAD_DOWN
            "F1" to 131, "F2" to 132, "F3" to 133, "F4" to 134,
            "F5" to 135, "F6" to 136, "F7" to 137, "F8" to 138,
            "F9" to 139, "F10" to 140, "F11" to 141, "F12" to 142,
            "Shift_L" to 59,     // KEYCODE_SHIFT_LEFT
            "Shift_R" to 60,
            "Control_L" to 129,  // KEYCODE_CTRL_LEFT
            "Control_R" to 130,
            "Meta_L" to 117,     // KEYCODE_META_LEFT
            "Meta_R" to 118,
            "Alt_L" to 57,       // KEYCODE_ALT_LEFT
            "Alt_R" to 58,
        )

        /** Resolves a key name to its Android keycode (chars use the text path). */
        fun keycodeFor(name: String): Int? = NAMED[name]
    }
}
