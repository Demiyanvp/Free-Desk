package ru.freodesk.mobile

import android.app.Activity
import android.content.ClipboardManager
import android.content.Context
import android.graphics.BitmapFactory
import android.graphics.Color
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.EditText
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.TextView
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Free-Desk для Android: просмотр экрана ПК и управление им с телефона.
 * Весь интерфейс — на русском языке.
 */
class MainActivity : Activity(), ScreenView.Listener {

    private lateinit var targetEdit: EditText
    private lateinit var pinEdit: EditText
    private lateinit var serverEdit: EditText
    private lateinit var serverRow: LinearLayout
    private lateinit var connectButton: Button
    private lateinit var statusText: TextView
    private lateinit var screenView: ScreenView
    private lateinit var keyboardSink: EditText
    private lateinit var modeButton: Button

    private val ui = Handler(Looper.getMainLooper())
    private val running = AtomicBoolean(false)
    private var frameThread: Thread? = null
    private var handle = 0L
    private var suppressText = false
    private val modifierState = HashMap<Int, Boolean>()
    private val modifierButtons = HashMap<Int, Button>()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val root = LinearLayout(this)
        root.orientation = LinearLayout.VERTICAL
        root.setBackgroundColor(0xFF15181D.toInt())

        // Предупреждение безопасности (всегда на виду, как в AnyDesk).
        val warn = TextView(this)
        warn.text =
            "⚠ Передавайте свой ID и принимайте подключения только от людей, которым вы полностью доверяете"
        warn.setTextColor(0xFFFFE28A.toInt())
        warn.setBackgroundColor(0xFF43351A.toInt())
        warn.textSize = 12f
        warn.setPadding(dp(10), dp(8), dp(10), dp(8))
        root.addView(warn)

        // Верхняя панель: адрес/ID, PIN, кнопка подключения.
        val top = LinearLayout(this)
        top.orientation = LinearLayout.HORIZONTAL
        top.setPadding(dp(6), dp(6), dp(6), dp(2))

        targetEdit = EditText(this)
        targetEdit.hint = "ID или IP-адрес"
        targetEdit.setSingleLine(true)
        targetEdit.setTextColor(Color.WHITE)
        top.addView(targetEdit, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))

        pinEdit = EditText(this)
        pinEdit.hint = "PIN"
        pinEdit.setSingleLine(true)
        pinEdit.inputType = InputType.TYPE_CLASS_NUMBER
        pinEdit.setTextColor(Color.WHITE)
        top.addView(pinEdit, LinearLayout.LayoutParams(dp(64), ViewGroup.LayoutParams.WRAP_CONTENT))

        connectButton = Button(this)
        connectButton.text = "Подключиться"
        connectButton.textSize = 12f
        connectButton.setOnClickListener { toggleConnection() }
        top.addView(connectButton)

        val settingsButton = Button(this)
        settingsButton.text = "⚙"
        settingsButton.textSize = 12f
        settingsButton.setOnClickListener { toggleServerRow() }
        top.addView(settingsButton)
        root.addView(top)

        // Строка настроек сервера (скрыта по умолчанию).
        serverRow = LinearLayout(this)
        serverRow.orientation = LinearLayout.HORIZONTAL
        serverRow.setPadding(dp(6), 0, dp(6), dp(4))
        serverRow.visibility = View.GONE
        serverEdit = EditText(this)
        serverEdit.hint = "свой сервер:порт, например vps.мой-домен.ру:21116"
        serverEdit.setSingleLine(true)
        serverEdit.setTextColor(Color.WHITE)
        serverEdit.setText(prefs().getString("server", "") ?: "")
        serverEdit.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
            override fun afterTextChanged(s: Editable?) {
                prefs().edit().putString("server", s?.toString() ?: "").apply()
            }
        })
        serverRow.addView(serverEdit, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        root.addView(serverRow)

        // Строка состояния.
        statusText = TextView(this)
        statusText.setTextColor(0xFF9FD3FF.toInt())
        statusText.textSize = 12f
        statusText.setPadding(dp(10), 0, dp(10), dp(4))
        statusText.text = "Ваш ID: " + deviceId()
        root.addView(statusText)

        // Удалённый экран.
        screenView = ScreenView(this)
        screenView.listener = this
        root.addView(
            screenView,
            LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f)
        )

        // Панель специальных клавиш.
        val scroll = HorizontalScrollView(this)
        val keys = LinearLayout(this)
        keys.orientation = LinearLayout.HORIZONTAL
        addKeyButton(keys, "Ctrl", 0x11, true)
        addKeyButton(keys, "Alt", 0x12, true)
        addKeyButton(keys, "Win", 0x5B, true)
        addKeyButton(keys, "Esc", 0x1B, false)
        addKeyButton(keys, "Tab", 0x09, false)
        addKeyButton(keys, "Enter", 0x0D, false)
        addKeyButton(keys, "⌫", 0x08, false)
        addKeyButton(keys, "Del", 0x2E, false)
        addKeyButton(keys, "↑", 0x26, false)
        addKeyButton(keys, "↓", 0x28, false)
        addKeyButton(keys, "←", 0x25, false)
        addKeyButton(keys, "→", 0x27, false)
        addKeyButton(keys, "F5", 0x74, false)
        scroll.addView(keys)
        root.addView(
            scroll,
            LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
        )

        // Нижняя панель.
        val bottom = LinearLayout(this)
        bottom.orientation = LinearLayout.HORIZONTAL
        modeButton = Button(this)
        modeButton.text = "Режим: касание"
        modeButton.textSize = 12f
        modeButton.setOnClickListener {
            screenView.touchpadMode = !screenView.touchpadMode
            modeButton.text = if (screenView.touchpadMode) "Режим: тачпад" else "Режим: касание"
        }
        bottom.addView(modeButton, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))

        val keyboardButton = Button(this)
        keyboardButton.text = "Клавиатура"
        keyboardButton.textSize = 12f
        keyboardButton.setOnClickListener { showKeyboard() }
        bottom.addView(keyboardButton, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))

        val clipboardButton = Button(this)
        clipboardButton.text = "Буфер"
        clipboardButton.textSize = 12f
        clipboardButton.setOnClickListener { sendClipboard() }
        bottom.addView(clipboardButton, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        root.addView(bottom)

        // Скрытое поле ввода — приёмник текста с экранной клавиатуры.
        keyboardSink = EditText(this)
        keyboardSink.inputType = InputType.TYPE_CLASS_TEXT
        keyboardSink.setTextColor(Color.TRANSPARENT)
        keyboardSink.setBackgroundColor(Color.TRANSPARENT)
        keyboardSink.alpha = 0.02f
        keyboardSink.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
            override fun afterTextChanged(s: Editable?) {
                if (suppressText) return
                val text = s?.toString() ?: ""
                if (text.isEmpty()) return
                val h = handle
                if (h != 0L) {
                    Native.textInput(h, text.toByteArray(Charsets.UTF_8))
                }
                suppressText = true
                keyboardSink.setText("")
                suppressText = false
            }
        })
        keyboardSink.setOnKeyListener { _, keyCode, event ->
            if (event.action == KeyEvent.ACTION_DOWN) {
                when (keyCode) {
                    KeyEvent.KEYCODE_DEL -> {
                        if (keyboardSink.text.isNullOrEmpty()) {
                            sendKey(0x08)
                        }
                        true
                    }
                    KeyEvent.KEYCODE_ENTER -> {
                        sendKey(0x0D)
                        true
                    }
                    else -> false
                }
            } else {
                false
            }
        }
        root.addView(keyboardSink, LinearLayout.LayoutParams(dp(1), dp(1)))

        setContentView(root)
    }

    // ------------------------------------------------------------------
    // Вспомогательные элементы интерфейса
    // ------------------------------------------------------------------

    private fun dp(value: Int): Int = (value * resources.displayMetrics.density).toInt()

    private fun prefs() = getSharedPreferences("freodesk", Context.MODE_PRIVATE)

    private fun status(text: String) {
        statusText.text = text
    }

    private fun addKeyButton(parent: LinearLayout, label: String, vk: Int, sticky: Boolean) {
        val button = Button(this)
        button.text = label
        button.textSize = 12f
        button.setTextColor(Color.WHITE)
        button.setBackgroundColor(0xFF333A44.toInt())
        button.setPadding(dp(8), 0, dp(8), 0)
        val lp = LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.WRAP_CONTENT,
            dp(42)
        )
        lp.setMargins(dp(2), 0, dp(2), 0)
        parent.addView(button, lp)
        if (sticky) {
            modifierButtons[vk] = button
            modifierState[vk] = false
            button.setOnClickListener { toggleModifier(vk) }
        } else {
            button.setOnClickListener { sendKey(vk) }
        }
    }

    private fun toggleModifier(vk: Int) {
        val now = !(modifierState[vk] ?: false)
        modifierState[vk] = now
        val h = handle
        if (h != 0L) {
            Native.keyEvent(h, vk, now, 0)
        }
        modifierButtons[vk]?.setBackgroundColor(
            if (now) 0xFF2E7D32.toInt() else 0xFF333A44.toInt()
        )
    }

    private fun releaseModifiers() {
        val h = handle
        for (vk in modifierState.keys.toList()) {
            val pressed = modifierState[vk] ?: false
            if (pressed && h != 0L) {
                Native.keyEvent(h, vk, false, 0)
            }
            modifierState[vk] = false
            modifierButtons[vk]?.setBackgroundColor(0xFF333A44.toInt())
        }
    }

    private fun sendKey(vk: Int) {
        val h = handle
        if (h == 0L) return
        Native.keyEvent(h, vk, true, 0)
        Native.keyEvent(h, vk, false, 0)
    }

    private fun toggleServerRow() {
        serverRow.visibility =
            if (serverRow.visibility == View.VISIBLE) View.GONE else View.VISIBLE
    }

    private fun showKeyboard() {
        keyboardSink.requestFocus()
        val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
        imm.showSoftInput(keyboardSink, InputMethodManager.SHOW_IMPLICIT)
    }

    private fun sendClipboard() {
        val h = handle
        if (h == 0L) {
            status("Нет подключения")
            return
        }
        val manager = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        val clip = manager.primaryClip
        val text = if (clip != null && clip.itemCount > 0) {
            clip.getItemAt(0).coerceToText(this).toString()
        } else {
            ""
        }
        if (text.isEmpty()) {
            status("Буфер обмена телефона пуст")
            return
        }
        Native.setClipboard(h, text.toByteArray(Charsets.UTF_8))
        status("Текст отправлен в буфер обмена компьютера")
    }

    // ------------------------------------------------------------------
    // Подключение
    // ------------------------------------------------------------------

    private fun deviceId(): Int {
        val saved = prefs().getInt("id", 0)
        if (saved >= 100_000_000) return saved
        val androidId = android.provider.Settings.Secure.getString(
            contentResolver,
            android.provider.Settings.Secure.ANDROID_ID
        ) ?: "freodesk-android"
        val hash = androidId.hashCode().toLong() and 0x7FFFFFFFL
        val id = (100_000_000L + hash % 900_000_000L).toInt()
        prefs().edit().putInt("id", id).apply()
        return id
    }

    private fun parseServer(text: String): Pair<String, Int> {
        val t = text.trim()
        if (!t.contains(":")) return Pair(t, 21116)
        val parts = t.split(":")
        val port = parts.getOrNull(1)?.toIntOrNull() ?: 21116
        return Pair(parts[0], port)
    }

    private fun toggleConnection() {
        if (handle != 0L) {
            disconnect("Отключено пользователем")
            return
        }
        val target = targetEdit.text.toString().trim()
        if (target.isEmpty()) {
            status("Укажите ID компьютера или IP-адрес")
            return
        }
        val pinText = pinEdit.text.toString().trim()
        val pinBytes = if (pinText.length >= 4) pinText.toByteArray(Charsets.UTF_8) else null
        val name = ("Телефон Free-Desk").toByteArray(Charsets.UTF_8)
        val digits = target.replace(" ", "").replace("-", "")
        val isId = digits.length == 9 && digits.all { it.isDigit() }

        val newHandle: Long
        if (isId) {
            val serverText = prefs().getString("server", "") ?: ""
            if (serverText.trim().isEmpty()) {
                status("Для подключения по ID укажите свой сервер (кнопка ⚙). В локальной сети подключитесь по IP.")
                serverRow.visibility = View.VISIBLE
                return
            }
            val (host, port) = parseServer(serverText)
            newHandle = Native.connectById(
                digits.toInt(),
                host.toByteArray(Charsets.UTF_8),
                port,
                port + 1,
                deviceId(),
                pinBytes,
                name,
                21115
            )
        } else {
            newHandle = Native.connectLan(
                target.toByteArray(Charsets.UTF_8),
                deviceId(),
                pinBytes,
                name,
                21115
            )
        }

        if (newHandle == 0L) {
            val err = Native.lastErrorText()
            status("Ошибка: " + if (err.isEmpty()) "не удалось начать подключение" else err)
            return
        }
        handle = newHandle
        connectButton.text = "Отключиться"
        status("Подключение…")
        startFrameLoop()
    }

    private fun disconnect(reason: String) {
        val h = handle
        handle = 0L
        if (h != 0L) {
            releaseModifiers()
            Native.disconnect(h)
        }
        running.set(false)
        frameThread = null
        connectButton.text = "Подключиться"
        status(reason)
    }

    private fun startFrameLoop() {
        if (running.get()) return
        running.set(true)
        val thread = Thread {
            while (running.get()) {
                val h = handle
                if (h == 0L) {
                    Thread.sleep(80)
                    continue
                }
                val packet = try {
                    Native.recvFrame(h)
                } catch (t: Throwable) {
                    null
                }
                if (packet == null || packet.size < 18) {
                    if (!Native.isConnected(h)) {
                        val err = Native.lastErrorText()
                        ui.post {
                            disconnect(
                                if (err.isEmpty()) "Соединение закрыто удалённым компьютером" else err
                            )
                        }
                        break
                    }
                    Thread.sleep(12)
                    continue
                }
                try {
                    val buffer = ByteBuffer.wrap(packet).order(ByteOrder.LITTLE_ENDIAN)
                    buffer.long // номер кадра
                    val width = buffer.short.toInt() and 0xFFFF
                    val height = buffer.short.toInt() and 0xFFFF
                    val cursorX = buffer.short.toInt() and 0xFFFF
                    val cursorY = buffer.short.toInt() and 0xFFFF
                    buffer.get() // форма курсора
                    val jpeg = packet.copyOfRange(17, packet.size)
                    val bitmap = BitmapFactory.decodeByteArray(jpeg, 0, jpeg.size)
                    if (bitmap != null) {
                        ui.post {
                            screenView.updateFrame(bitmap)
                            screenView.updateCursor(cursorX, cursorY)
                            if (width > 0 && height > 0) {
                                status("Экран ${width}×${height} · управление активно")
                            }
                        }
                    }
                } catch (t: Throwable) {
                    // Повреждённый кадр пропускаем.
                }
                Thread.sleep(8)
            }
        }
        thread.isDaemon = true
        frameThread = thread
        thread.start()
    }

    // ------------------------------------------------------------------
    // Обратные вызовы экрана
    // ------------------------------------------------------------------

    override fun onMove(x: Int, y: Int) {
        val h = handle
        if (h != 0L) Native.mouseMove(h, x, y)
    }

    override fun onButton(button: Int, down: Boolean) {
        val h = handle
        if (h != 0L) Native.mouseButton(h, button, down)
    }

    override fun onWheel(delta: Int) {
        val h = handle
        if (h != 0L) Native.wheel(h, delta)
    }

    override fun onDestroy() {
        disconnect("Приложение закрыто")
        super.onDestroy()
    }
}
