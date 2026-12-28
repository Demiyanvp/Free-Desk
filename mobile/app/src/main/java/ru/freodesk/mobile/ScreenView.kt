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
import kotlin.math.max
import kotlin.math.min

/**
 * Отображение удалённого экрана и обработка касаний.
 *
 * Два режима, как в RustDesk:
 *  - режим прямого касания — палец указывает точку на экране;
 *  - режим тачпада — палец двигает курсор относительно (удобно на телефоне),
 *    короткое касание — левый клик, долгое — правый клик, два пальца — прокрутка.
 *
 * Положение курсора считается локально (предсказание), а не берётся из кадров:
 * иначе задержка сети «дёргает» курсор туда-сюда.
 */
class ScreenView(context: Context) : View(context) {

    interface Listener {
        fun onMove(x: Int, y: Int)
        fun onButton(button: Int, down: Boolean)
        fun onWheel(delta: Int)
    }

    var listener: Listener? = null

    /** true — тачпад, false — прямое касание. */
    var touchpadMode: Boolean = false
        set(value) {
            field = value
            invalidate()
        }

    /** true — картинка растягивается на весь экран (с обрезкой краёв), false — вписывается целиком. */
    var fillMode: Boolean = false
        set(value) {
            field = value
            invalidate()
        }

    /** Чувствительность тачпада (во сколько пикселей экрана превращается пиксель пальца). */
    var sensitivity: Float = 1.6f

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

    private fun contentRect(): RectF {
        val vw = width.toFloat().coerceAtLeast(1f)
        val vh = height.toFloat().coerceAtLeast(1f)
        val bmp = frame ?: return RectF(0f, 0f, vw, vh)
        val scale = if (fillMode) {
            max(vw / bmp.width, vh / bmp.height)
        } else {
            min(vw / bmp.width, vh / bmp.height)
        }
        val dw = bmp.width * scale
        val dh = bmp.height * scale
        return RectF(
            (vw - dw) / 2f,
            (vh - dh) / 2f,
            (vw + dw) / 2f,
            (vh + dh) / 2f
        )
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        canvas.drawColor(Color.BLACK)
        val bmp = frame ?: return
        val rect = contentRect()
        canvas.drawBitmap(bmp, null, rect, imagePaint)

        // Курсор удалённого компьютера (локальное предсказание).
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
        if (dx == 0f && dy == 0f) return
        if (rect.width() <= 1f || rect.height() <= 1f) return
        val kx = remoteW / rect.width() * sensitivity
        val ky = remoteH / rect.height() * sensitivity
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
                    // Используем все промежуточные точки, чтобы движение было плавным.
                    var px = lastTouchX
                    var py = lastTouchY
                    val history = event.historySize
                    for (i in 0 until history) {
                        val hx = event.getHistoricalX(0, i)
                        val hy = event.getHistoricalY(0, i)
                        moved += abs(hx - px) + abs(hy - py)
                        sendRelative(hx - px, hy - py, rect)
                        px = hx
                        py = hy
                    }
                    moved += abs(event.x - px) + abs(event.y - py)
                    sendRelative(event.x - px, event.y - py, rect)
                    lastTouchX = event.x
                    lastTouchY = event.y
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
                    if (moved < 20f) {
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
