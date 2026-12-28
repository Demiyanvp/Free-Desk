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
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min

/**
 * Отображение удалённого экрана и обработка касаний.
 *
 * Четыре режима:
 *  - [Mode.TOUCH] «Касание» — палец указывает точку на экране ПК;
 *  - [Mode.TRACKPAD] «Тачпад» — палец двигает курсор относительно, короткое касание —
 *    левый клик, удержание — правый, два пальца — прокрутка;
 *  - [Mode.VIEW] «Просмотр» — управление не отправляется вообще, только смотрите;
 *    видно, где находится курсор ПК;
 *  - [Mode.ZOOM] «Масштаб» — палец двигает картинку, два пальца меняют масштаб,
 *    двойное касание сбрасывает масштаб.
 *
 * Картинка всегда подстраивается под экран телефона: сохраняются пропорции удалённого
 * экрана, лишнее место заполняется чёрным (или обрезается в полноэкранном режиме).
 */
class ScreenView(context: Context) : View(context) {

    interface Listener {
        fun onMove(x: Int, y: Int)
        fun onButton(button: Int, down: Boolean)
        fun onWheel(delta: Int)
    }

    /** Режимы работы экрана. */
    enum class Mode(val title: String) {
        TOUCH("Касание"),
        TRACKPAD("Тачпад"),
        VIEW("Просмотр"),
        ZOOM("Масштаб"),
    }

    var listener: Listener? = null

    /** Текущий режим. В режимах VIEW и ZOOM ввод на ПК не отправляется. */
    var mode: Mode = Mode.TOUCH
        set(value) {
            field = value
            if (value == Mode.ZOOM || value == Mode.VIEW) {
                // курсор берём из кадров, локальное предсказание не нужно
                lastIncomingCursorX?.let { cursorX = it.toFloat() }
                lastIncomingCursorY?.let { cursorY = it.toFloat() }
            }
            invalidate()
        }

    /** true — картинка заполняет экран с обрезкой, false — вписывается целиком. */
    var fillMode: Boolean = false
        set(value) {
            field = value
            invalidate()
        }

    /** Чувствительность тачпада. */
    var sensitivity: Float = 1.6f

    private var frame: Bitmap? = null
    private var remoteW = 1920
    private var remoteH = 1080

    /** Положение курсора в координатах удалённого экрана. */
    private var cursorX = 960f
    private var cursorY = 540f

    /** Масштаб и сдвиг, задаваемые в режимах «Просмотр» и «Масштаб». */
    private var zoom = 1f
    private var panX = 0f
    private var panY = 0f

    private var lastIncomingCursorX: Int? = null
    private var lastIncomingCursorY: Int? = null
    private var lastPointerAt = 0L

    private val imagePaint = Paint(Paint.FILTER_BITMAP_FLAG)
    private val cursorPaint = Paint().apply {
        color = Color.WHITE
        strokeWidth = 3f
        style = Paint.Style.STROKE
    }
    private val cursorPath = Path()
    private val cursorFill = Paint().apply {
        color = Color.argb(210, 20, 20, 20)
        style = Paint.Style.FILL
    }

    private var lastTouchX = 0f
    private var lastTouchY = 0f
    private var downAt = 0L
    private var moved = 0f
    private var scrollAccum = 0f
    private var scrollAnchorY = 0f
    private var twoFinger = false
    private var leftDown = false

    private var pinchStartDistance = 0f
    private var pinchStartZoom = 1f
    private var panStartX = 0f
    private var panStartY = 0f
    private var lastTapAt = 0L
    private var lastTapX = 0f
    private var lastTapY = 0f

    /** Новый кадр экрана. */
    fun updateFrame(bitmap: Bitmap) {
        frame = bitmap
        remoteW = bitmap.width
        remoteH = bitmap.height
        clampPan()
        invalidate()
    }

    /**
     * Положение курсора ПК из кадра.
     *
     * В режиме «Масштаб» показываем его всегда. В режиме «Просмотр» — только когда
     * вы не касались экрана: пока вы указываете, видно вашу виртуальную мышь
     * (её же рисует ПК).
     */
    fun setRemoteCursor(x: Int, y: Int) {
        lastIncomingCursorX = x
        lastIncomingCursorY = y
        val idle = System.currentTimeMillis() - lastPointerAt > 3000
        if (mode == Mode.ZOOM || (mode == Mode.VIEW && idle)) {
            cursorX = x.toFloat()
            cursorY = y.toFloat()
            invalidate()
        }
    }

    /** Сбросить масштаб и сдвиг. */
    fun resetZoom() {
        zoom = 1f
        panX = 0f
        panY = 0f
        invalidate()
    }

    private fun baseRect(): RectF {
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

    /** Итоговый прямоугольник картинки с учётом масштаба и сдвига. */
    private fun contentRect(): RectF {
        val base = baseRect()
        if (zoom == 1f && panX == 0f && panY == 0f) return base
        val cx = base.centerX()
        val cy = base.centerY()
        val hw = base.width() / 2f * zoom
        val hh = base.height() / 2f * zoom
        return RectF(
            cx - hw + panX,
            cy - hh + panY,
            cx + hw + panX,
            cy + hh + panY
        )
    }

    /** Не даём утащить картинку за пределы экрана. */
    private fun clampPan() {
        if (zoom <= 1.001f) {
            panX = 0f
            panY = 0f
            return
        }
        val base = baseRect()
        val maxX = base.width() * (zoom - 1f) / 2f
        val maxY = base.height() * (zoom - 1f) / 2f
        panX = panX.coerceIn(-maxX, maxX)
        panY = panY.coerceIn(-maxY, maxY)
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        canvas.drawColor(Color.BLACK)
        val bmp = frame ?: return
        val rect = contentRect()
        canvas.drawBitmap(bmp, null, rect, imagePaint)

        // Курсор ПК рисуется всегда: и когда управляем мы, и когда управление у владельца.
        val includeCursor = cursorX >= 0f && cursorX <= remoteW * 1.5f
        if (!includeCursor) return
        val cx = rect.left + cursorX / remoteW.toFloat() * rect.width()
        val cy = rect.top + cursorY / remoteH.toFloat() * rect.height()
        val size = 26f * zoom.coerceIn(1f, 2.5f)
        cursorPath.reset()
        cursorPath.moveTo(cx, cy)
        cursorPath.lineTo(cx, cy + size)
        cursorPath.lineTo(cx + size * 0.31f, cy + size * 0.73f)
        cursorPath.lineTo(cx + size * 0.69f, cy + size * 0.73f)
        cursorPath.close()
        canvas.drawPath(cursorPath, cursorFill)
        canvas.drawPath(cursorPath, cursorPaint)
    }

    private fun sendAbsolute(x: Float, y: Float, rect: RectF) {
        if (rect.width() <= 1f || rect.height() <= 1f) return
        val rx = ((x - rect.left) / rect.width() * remoteW).toInt().coerceIn(0, remoteW - 1)
        val ry = ((y - rect.top) / rect.height() * remoteH).toInt().coerceIn(0, remoteH - 1)
        if (mode == Mode.ZOOM) return
        cursorX = rx.toFloat()
        cursorY = ry.toFloat()
        lastPointerAt = System.currentTimeMillis()
        // В режиме «Просмотр» уходит только положение указателя: хост его не
        // применяет, но рисует виртуальную мышь на своём экране.
        listener?.onMove(rx, ry)
        invalidate()
    }

    private fun sendRelative(dx: Float, dy: Float, rect: RectF) {
        if (dx == 0f && dy == 0f) return
        if (rect.width() <= 1f || rect.height() <= 1f) return
        if (!inputEnabled()) return
        val kx = remoteW / rect.width() * sensitivity / zoom
        val ky = remoteH / rect.height() * sensitivity / zoom
        cursorX = (cursorX + dx * kx).coerceIn(0f, (remoteW - 1).toFloat())
        cursorY = (cursorY + dy * ky).coerceIn(0f, (remoteH - 1).toFloat())
        listener?.onMove(cursorX.toInt(), cursorY.toInt())
        invalidate()
    }

    /** Отправляем ли нажатия и прокрутку (в «Просмотре» и «Масштабе» — нет). */
    private fun inputEnabled(): Boolean = mode == Mode.TOUCH || mode == Mode.TRACKPAD

    private fun wheelFrom(delta: Float) {
        scrollAccum += delta
        val step = 90f
        while (abs(scrollAccum) >= step) {
            val notch = if (scrollAccum > 0) -1 else 1
            listener?.onWheel(notch)
            scrollAccum -= if (scrollAccum > 0) step else -step
        }
    }

    private fun distance(event: MotionEvent): Float {
        if (event.pointerCount < 2) return 0f
        return hypot(event.getX(0) - event.getX(1), event.getY(0) - event.getY(1))
    }

    private fun handleDoubleTap(x: Float, y: Float): Boolean {
        val now = System.currentTimeMillis()
        val near = abs(x - lastTapX) < 80f && abs(y - lastTapY) < 80f
        val quick = now - lastTapAt < 320
        lastTapAt = now
        lastTapX = x
        lastTapY = y
        if (near && quick) {
            if (mode == Mode.ZOOM) {
                if (zoom > 1.05f) {
                    resetZoom()
                } else {
                    zoom = 2f
                    clampPan()
                    invalidate()
                }
            } else if (zoom > 1.01f) {
                resetZoom()
            }
            lastTapAt = 0L
            return true
        }
        return false
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        val rect = contentRect()
        val scaling = mode == Mode.VIEW || mode == Mode.ZOOM
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                lastTouchX = event.x
                lastTouchY = event.y
                panStartX = panX
                panStartY = panY
                downAt = System.currentTimeMillis()
                moved = 0f
                twoFinger = false
                scrollAccum = 0f
                if (scaling) {
                    handleDoubleTap(event.x, event.y)
                } else if (mode == Mode.TOUCH) {
                    leftDown = true
                    sendAbsolute(event.x, event.y, rect)
                    listener?.onButton(0, true)
                } else if (mode == Mode.VIEW) {
                    sendAbsolute(event.x, event.y, rect)
                }
            }

            MotionEvent.ACTION_POINTER_DOWN -> {
                if (event.pointerCount >= 2) {
                    twoFinger = true
                    pinchStartDistance = distance(event)
                    pinchStartZoom = zoom
                    scrollAnchorY = (event.getY(0) + event.getY(1)) / 2f
                    if (!scaling && leftDown) {
                        leftDown = false
                        listener?.onButton(0, false)
                    }
                }
            }

            MotionEvent.ACTION_MOVE -> {
                if (twoFinger && event.pointerCount >= 2) {
                    if (scaling) {
                        val d = distance(event)
                        if (pinchStartDistance > 1f && d > 1f) {
                            zoom = (pinchStartZoom * d / pinchStartDistance).coerceIn(0.5f, 6f)
                            clampPan()
                            invalidate()
                        }
                        scrollAnchorY = (event.getY(0) + event.getY(1)) / 2f
                    } else {
                        val y = (event.getY(0) + event.getY(1)) / 2f
                        wheelFrom(y - scrollAnchorY)
                        scrollAnchorY = y
                    }
                } else if (scaling) {
                    panX = panStartX + (event.x - lastTouchX)
                    panY = panStartY + (event.y - lastTouchY)
                    clampPan()
                    invalidate()
                } else if (mode == Mode.TRACKPAD) {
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
                    panStartX = panX
                    panStartY = panY
                }
            }

            MotionEvent.ACTION_UP -> {
                val elapsed = System.currentTimeMillis() - downAt
                if (mode == Mode.TRACKPAD && !twoFinger) {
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
