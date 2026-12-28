package ru.freodesk.mobile

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.view.MotionEvent
import android.view.View
import kotlin.math.abs

/**
 * Отображение удалённого экрана и обработка касаний.
 *
 * Два режима, как в RustDesk:
 *  - режим прямого касания — палец указывает точку на экране;
 *  - режим тачпада — палец двигает курсор относительно (удобно на телефоне),
 *    короткое касание — левый клик, долгое — правый клик, два пальца — прокрутка.
 */
class ScreenView(context: Context) : View(context) {

    interface Listener {
        fun onMove(x: Int, y: Int)
        fun onButton(button: Int, down: Boolean)
        fun onWheel(delta: Int)
    }

    var listener: Listener? = null

    var touchpadMode: Boolean = false
        set(value) {
            field = value
            invalidate()
        }

    private var frame: Bitmap? = null
    private var remoteW = 1920
    private var remoteH = 1080
    private var cursorX = 960f
    private var cursorY = 540f

    private val imagePaint = Paint(Paint.FILTER_BITMAP_FLAG)
    private val cursorPaint = Paint().apply {
        color = Color.WHITE
        strokeWidth = 3f
        style = Paint.Style.STROKE
    }
    private val cursorPath = Path()

    private var lastTouchX = 0f
    private var lastTouchY = 0f
    private var downAt = 0L
    private var moved = 0f
    private var scrollAccum = 0f
    private var scrollAnchorY = 0f
    private var twoFinger = false
    private var leftDown = false

    fun updateFrame(bitmap: Bitmap) {
        frame = bitmap
        remoteW = bitmap.width
        remoteH = bitmap.height
        invalidate()
    }

    fun updateCursor(x: Int, y: Int) {
        cursorX = x.toFloat()
        cursorY = y.toFloat()
    }

    private fun contentRect(): RectF {
        val bmp = frame ?: return RectF(0f, 0f, width.toFloat().coerceAtLeast(1f), height.toFloat().coerceAtLeast(1f))
        val scale = minOf(width.toFloat() / bmp.width, height.toFloat() / bmp.height)
        val dw = bmp.width * scale
        val dh = bmp.height * scale
        val left = (width - dw) / 2f
        val top = (height - dh) / 2f
        return RectF(left, top, left + dw, top + dh)
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        canvas.drawColor(Color.BLACK)
        val bmp = frame ?: return
        val rect = contentRect()
        canvas.drawBitmap(bmp, null, rect, imagePaint)

        // Курсор удалённого компьютера.
        val cx = rect.left + cursorX / remoteW.toFloat() * rect.width()
        val cy = rect.top + cursorY / remoteH.toFloat() * rect.height()
        cursorPath.reset()
        cursorPath.moveTo(cx, cy)
        cursorPath.lineTo(cx, cy + 26f)
        cursorPath.lineTo(cx + 8f, cy + 19f)
        cursorPath.lineTo(cx + 18f, cy + 19f)
        cursorPath.close()
        canvas.drawPath(cursorPath, cursorPaint)
    }

    private fun sendAbsolute(x: Float, y: Float, rect: RectF) {
        if (rect.width() <= 1f || rect.height() <= 1f) return
        val rx = ((x - rect.left) / rect.width() * remoteW).toInt().coerceIn(0, remoteW - 1)
        val ry = ((y - rect.top) / rect.height() * remoteH).toInt().coerceIn(0, remoteH - 1)
        cursorX = rx.toFloat()
        cursorY = ry.toFloat()
        listener?.onMove(rx, ry)
        invalidate()
    }

    private fun sendRelative(dx: Float, dy: Float, rect: RectF) {
        if (rect.width() <= 1f || rect.height() <= 1f) return
        val kx = remoteW / rect.width() * 1.6f
        val ky = remoteH / rect.height() * 1.6f
        cursorX = (cursorX + dx * kx).coerceIn(0f, (remoteW - 1).toFloat())
        cursorY = (cursorY + dy * ky).coerceIn(0f, (remoteH - 1).toFloat())
        listener?.onMove(cursorX.toInt(), cursorY.toInt())
        invalidate()
    }

    private fun wheelFrom(delta: Float) {
        scrollAccum += delta
        val step = 90f
        while (abs(scrollAccum) >= step) {
            val notch = if (scrollAccum > 0) -1 else 1
            listener?.onWheel(notch)
            scrollAccum -= if (scrollAccum > 0) step else -step
        }
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        val rect = contentRect()
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                lastTouchX = event.x
                lastTouchY = event.y
                downAt = System.currentTimeMillis()
                moved = 0f
                twoFinger = false
                scrollAccum = 0f
                if (!touchpadMode) {
                    leftDown = true
                    sendAbsolute(event.x, event.y, rect)
                    listener?.onButton(0, true)
                }
            }

            MotionEvent.ACTION_POINTER_DOWN -> {
                if (event.pointerCount >= 2) {
                    twoFinger = true
                    scrollAnchorY = (event.getY(0) + event.getY(1)) / 2f
                    if (!touchpadMode && leftDown) {
                        leftDown = false
                        listener?.onButton(0, false)
                    }
                }
            }

            MotionEvent.ACTION_MOVE -> {
                if (twoFinger && event.pointerCount >= 2) {
                    val y = (event.getY(0) + event.getY(1)) / 2f
                    wheelFrom(y - scrollAnchorY)
                    scrollAnchorY = y
                } else if (touchpadMode) {
                    val dx = event.x - lastTouchX
                    val dy = event.y - lastTouchY
                    lastTouchX = event.x
                    lastTouchY = event.y
                    moved += abs(dx) + abs(dy)
                    sendRelative(dx, dy, rect)
                } else {
                    moved += abs(event.x - lastTouchX) + abs(event.y - lastTouchY)
                    lastTouchX = event.x
                    lastTouchY = event.y
                    sendAbsolute(event.x, event.y, rect)
                }
            }

            MotionEvent.ACTION_POINTER_UP -> {
                if (event.pointerCount <= 2) {
                    twoFinger = false
                    scrollAnchorY = 0f
                }
            }

            MotionEvent.ACTION_UP -> {
                val elapsed = System.currentTimeMillis() - downAt
                if (touchpadMode) {
                    if (moved < 18f) {
                        if (elapsed >= 450) {
                            listener?.onButton(1, true)
                            listener?.onButton(1, false)
                        } else {
                            listener?.onButton(0, true)
                            listener?.onButton(0, false)
                        }
                    }
                } else if (leftDown) {
                    leftDown = false
                    listener?.onButton(0, false)
                }
                twoFinger = false
                performClick()
            }

            MotionEvent.ACTION_CANCEL -> {
                if (leftDown) {
                    leftDown = false
                    listener?.onButton(0, false)
                }
                twoFinger = false
            }
        }
        return true
    }

    override fun performClick(): Boolean {
        super.performClick()
        return true
    }
}
