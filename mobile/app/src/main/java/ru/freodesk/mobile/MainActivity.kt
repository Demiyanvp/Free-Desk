package ru.freodesk.mobile

import android.app.Activity
import android.app.AlertDialog
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.content.pm.PackageManager
import android.Manifest
import android.content.Intent
import android.graphics.BitmapFactory
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.graphics.Color
import android.os.Build
import android.net.Uri
import android.os.Bundle
import android.provider.DocumentsContract
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.text.Editable
import android.text.TextUtils
import android.text.InputType
import android.text.TextWatcher
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.TextView
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Free-Desk для Android: просмотр экрана ПК и управление им с телефона.
 * Весь интерфейс — на русском языке.
 *
 * Вёрстка собрана под портретную ориентацию: поле «ID/адрес» и кнопка подключения
 * видны сразу и не требуют поворота телефона.
 */
class MainActivity : Activity(), ScreenView.Listener {

    companion object {
        /** Сколько раз подряд пробуем переподключиться автоматически. */
        private const val RECONNECT_TRIES = 3

        /** Пауза перед следующей попыткой, мс. */
        private const val RECONNECT_DELAY_MS = 1500L

        /** Живой сеанс: переживает пересоздание окна (поворот, возврат из фона). */
        @Volatile
        private var liveHandle = 0L

        @Volatile
        private var liveTarget = ""

        // Права сессии: те же номера битов, что в ядре (`PermissionSet`).
        private const val P_VIEW = 1
        private const val P_CONTROL = 1 shl 1
        private const val P_CLIP_READ = 1 shl 2
        private const val P_CLIP_WRITE = 1 shl 3
        private const val P_FILES = 1 shl 4
        private const val P_AUDIO = 1 shl 5
        private const val P_PRINT = 1 shl 6
        private const val P_SPECIAL = 1 shl 7
        private const val P_HOTKEYS = 1 shl 8

        private const val PROFILE_VIEW_ONLY = 0
        private const val PROFILE_CONTROL = 1
        private const val PROFILE_FILES_ONLY = 2
        private const val PROFILE_PRINT_ONLY = 3
        private const val PROFILE_FULL = 4
        private const val PROFILE_CUSTOM = 5
    }

    private lateinit var targetEdit: EditText
    private lateinit var pinEdit: EditText
    private lateinit var serverEdit: EditText
    private lateinit var connectPanel: LinearLayout
    private lateinit var serverRow: LinearLayout
    private lateinit var historyRow: LinearLayout
    private lateinit var historyScroll: HorizontalScrollView
    private lateinit var connectButton: Button
    private lateinit var statusText: TextView
    private lateinit var screenView: ScreenView
    private lateinit var keyboardSink: EditText
    private lateinit var modeButton: Button
    private lateinit var fullscreenButton: Button
    private lateinit var warningButton: Button
    private lateinit var warningText: View
    private lateinit var controlBox: CheckBox
    private lateinit var audioBox: CheckBox
    private lateinit var soundButton: Button
    private lateinit var keysScroll: HorizontalScrollView
    private var lastStatus = ""
    private var screenLabel = ""
    private val audioRunning = AtomicBoolean(true)
    private val PICK_FILE = 4711
    private val PICK_TREE = 4712
    private val fileEventsRunning = AtomicBoolean(true)
    private var audioThread: Thread? = null
    @Volatile
    private var soundOn = true

    private val ui = Handler(Looper.getMainLooper())
    private val running = AtomicBoolean(false)
    private var frameThread: Thread? = null
    private var handle = 0L
    /** Сколько попыток переподключения осталось. */
    private var reconnectLeft = 0
    private var suppressText = false
    private var fullscreen = false
    private val modifierState = HashMap<Int, Boolean>()
    private val modifierButtons = HashMap<Int, Button>()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        // Экран не гаснет, пока приложение открыто.
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)

        val root = LinearLayout(this)
        root.orientation = LinearLayout.VERTICAL
        root.setBackgroundColor(0xFF15181D.toInt())
        // Отступы под «челку» и системные панели не мешают полям ввода.
        root.setPadding(0, 0, 0, 0)

        // ------------------------------------------------------------------
        // Предупреждение безопасности: по умолчанию показано, скрывается нажатием
        // и запоминается (вернуть можно из настроек ⚙).
        // ------------------------------------------------------------------
        val warn = TextView(this)
        warn.text = "⚠ Принимайте подключения только от тех, кому доверяете"
        warn.setTextColor(0xFFFFE28A.toInt())
        warn.setBackgroundColor(0xFF43351A.toInt())
        warn.textSize = 12f
        warn.setPadding(dp(10), dp(6), dp(10), dp(6))
        warn.setOnClickListener { setWarningHidden(true) }
        warningText = warn
        root.addView(warn)

        // ------------------------------------------------------------------
        // Панель подключения (скрывается в полноэкранном режиме).
        // ------------------------------------------------------------------
        connectPanel = LinearLayout(this)
        connectPanel.orientation = LinearLayout.VERTICAL
        connectPanel.setPadding(dp(6), dp(4), dp(6), 0)

        // Строка 1: адрес или ID + кнопка настроек.
        val addressRow = LinearLayout(this)
        addressRow.orientation = LinearLayout.HORIZONTAL
        targetEdit = EditText(this)
        targetEdit.hint = "ID компьютера или IP-адрес"
        targetEdit.setSingleLine(true)
        targetEdit.textSize = 14f
        targetEdit.setTextColor(Color.WHITE)
        targetEdit.setHintTextColor(0xFF7F8A99.toInt())
        addressRow.addView(
            targetEdit,
            LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        )
        val settingsButton = Button(this)
        settingsButton.text = "⚙"
        settingsButton.textSize = 12f
        settingsButton.setOnClickListener { toggleServerRow() }
        addressRow.addView(
            settingsButton,
            LinearLayout.LayoutParams(dp(52), dp(44))
        )
        connectPanel.addView(addressRow)

        // Строка 2: PIN и кнопка подключения (одинаковая ширина при любом тексте).
        val connectRow = LinearLayout(this)
        connectRow.orientation = LinearLayout.HORIZONTAL
        pinEdit = EditText(this)
        pinEdit.hint = "PIN"
        pinEdit.setSingleLine(true)
        pinEdit.textSize = 14f
        pinEdit.inputType = InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_VARIATION_PASSWORD
        pinEdit.setTextColor(Color.WHITE)
        pinEdit.setHintTextColor(0xFF7F8A99.toInt())
        connectRow.addView(pinEdit, LinearLayout.LayoutParams(0, dp(48), 0.32f))

        connectButton = Button(this)
        connectButton.text = "Подключиться"
        connectButton.textSize = 13f
        connectButton.setOnClickListener { toggleConnection() }
        connectRow.addView(connectButton, LinearLayout.LayoutParams(0, dp(48), 0.48f))

        fullscreenButton = Button(this)
        fullscreenButton.text = "⛶ Экран"
        fullscreenButton.textSize = 12f
        fullscreenButton.setOnClickListener { setFullscreen(!fullscreen) }
        connectRow.addView(fullscreenButton, LinearLayout.LayoutParams(0, dp(48), 0.20f))
        connectPanel.addView(connectRow)

        // Доступы на время подключения: управление и звук.
        val accessRow = LinearLayout(this)
        accessRow.orientation = LinearLayout.HORIZONTAL
        controlBox = CheckBox(this)
        controlBox.text = "Управление"
        controlBox.textSize = 12f
        controlBox.setTextColor(Color.WHITE)
        controlBox.isChecked = prefs().getBoolean("want_control", true)
        controlBox.setOnCheckedChangeListener { _, checked ->
            prefs().edit().putBoolean("want_control", checked).apply()
        }
        accessRow.addView(controlBox)
        audioBox = CheckBox(this)
        audioBox.text = "Звук"
        audioBox.textSize = 12f
        audioBox.setTextColor(Color.WHITE)
        audioBox.isChecked = prefs().getBoolean("want_audio", true)
        audioBox.setOnCheckedChangeListener { _, checked ->
            prefs().edit().putBoolean("want_audio", checked).apply()
            if (handle != 0L) {
                Native.setAudio(handle, checked)
                soundOn = checked
                soundButton.text = if (checked) "🔊 Звук" else "🔇 Звук"
            }
        }
        accessRow.addView(audioBox)
        connectPanel.addView(accessRow)
        val filesRow = LinearLayout(this)
        filesRow.orientation = LinearLayout.HORIZONTAL
        val sendFileButton = Button(this)
        sendFileButton.text = "📎 Отправить файл"
        sendFileButton.textSize = 11f
        sendFileButton.isAllCaps = false
        sendFileButton.setOnClickListener { pickFile() }
        filesRow.addView(sendFileButton, LinearLayout.LayoutParams(0, dp(40), 1f))
        val receivedButton = Button(this)
        receivedButton.text = "📥 Принятые"
        receivedButton.textSize = 11f
        receivedButton.isAllCaps = false
        receivedButton.setOnClickListener { showReceivedFiles() }
        filesRow.addView(receivedButton, LinearLayout.LayoutParams(0, dp(40), 1f))
        connectPanel.addView(filesRow)

        // Второй ряд: обзор папок телефона (как в файловом менеджере) и выбор папки.
        val filesRow2 = LinearLayout(this)
        filesRow2.orientation = LinearLayout.HORIZONTAL
        val browseButton = Button(this)
        browseButton.text = "📂 Обзор папок"
        browseButton.textSize = 11f
        browseButton.isAllCaps = false
        browseButton.setOnClickListener { browseFolders() }
        filesRow2.addView(browseButton, LinearLayout.LayoutParams(0, dp(40), 1f))
        val folderButton = Button(this)
        folderButton.text = "🗂 Выбрать папку"
        folderButton.textSize = 11f
        folderButton.isAllCaps = false
        folderButton.setOnClickListener { chooseFolder() }
        filesRow2.addView(folderButton, LinearLayout.LayoutParams(0, dp(40), 1f))
        connectPanel.addView(filesRow2)
        val filesHint = TextView(this)
        filesHint.text =
            "«Обзор папок» — ходить по папкам телефона и отправлять файлы. " +
                "Файлы с компьютера приходят в «Принятые»."
        filesHint.textSize = 10f
        filesHint.setTextColor(0xFF7F8A99.toInt())
        connectPanel.addView(filesHint)

        val accessHint = TextView(this)
        accessHint.text =
            "Без «Управления» сессия идёт в режиме просмотра, без «Звука» звук с ПК не слышно."
        accessHint.textSize = 10f
        accessHint.setTextColor(0xFF7F8A99.toInt())
        connectPanel.addView(accessHint)

        // Строка 3: история подключений (последние адреса, до 8 штук).
        historyScroll = HorizontalScrollView(this)
        historyScroll.isHorizontalScrollBarEnabled = false
        historyRow = LinearLayout(this)
        historyRow.orientation = LinearLayout.HORIZONTAL
        historyScroll.addView(historyRow)
        historyScroll.visibility = View.GONE
        connectPanel.addView(
            historyScroll,
            LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            )
        )

        // Строка 4: свой сервер + переключатель предупреждения (скрыта по умолчанию).
        serverRow = LinearLayout(this)
        serverRow.orientation = LinearLayout.VERTICAL
        serverRow.visibility = View.GONE
        serverEdit = EditText(this)
        serverEdit.hint = "свой сервер:порт, например vps.мой-домен.ру:21116"
        serverEdit.setSingleLine(true)
        serverEdit.textSize = 13f
        serverEdit.setTextColor(Color.WHITE)
        serverEdit.setHintTextColor(0xFF7F8A99.toInt())
        serverEdit.setText(prefs().getString("server", "") ?: "")
        serverEdit.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
            override fun afterTextChanged(s: Editable?) {
                prefs().edit().putString("server", s?.toString() ?: "").apply()
            }
        })
        serverRow.addView(
            serverEdit,
            LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            )
        )

        warningButton = Button(this)
        warningButton.textSize = 11f
        warningButton.setOnClickListener { setWarningHidden(warningText.visibility == View.VISIBLE) }
        serverRow.addView(
            warningButton,
            LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                dp(40)
            )
        )

        val clearHistory = Button(this)
        clearHistory.text = "Очистить историю подключений"
        clearHistory.textSize = 11f
        clearHistory.setOnClickListener {
            saveHistory(emptyList())
            status("История подключений очищена")
        }
        serverRow.addView(
            clearHistory,
            LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                dp(40)
            )
        )
        connectPanel.addView(serverRow)
        root.addView(connectPanel)

        // Строка состояния.
        statusText = TextView(this)
        statusText.setTextColor(0xFF9FD3FF.toInt())
        statusText.textSize = 12f
        statusText.setPadding(dp(10), dp(2), dp(10), dp(4))
        statusText.text = "Ваш ID: " + deviceId()
        root.addView(statusText)

        // Удалённый экран.
        screenView = ScreenView(this)
        screenView.listener = this
        screenView.fillMode = false
        root.addView(
            screenView,
            LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f)
        )

        // Панель специальных клавиш.
        val scroll = HorizontalScrollView(this)
        scroll.isHorizontalScrollBarEnabled = false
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
        // Полный ряд F1–F12: без них не добраться до меню и настроек программ.
        for (index in 1..12) {
            if (index == 5) continue
            addKeyButton(keys, "F$index", 0x6F + index, false)
        }
        // Готовые сочетания — одним нажатием.
        val presets = listOf(
            "Ctrl+C" to intArrayOf(0x11, 0x43),
            "Ctrl+V" to intArrayOf(0x11, 0x56),
            "Ctrl+X" to intArrayOf(0x11, 0x58),
            "Ctrl+A" to intArrayOf(0x11, 0x41),
            "Ctrl+Z" to intArrayOf(0x11, 0x5A),
            "Ctrl+S" to intArrayOf(0x11, 0x53),
            "Alt+Tab" to intArrayOf(0x12, 0x09),
            "Alt+F4" to intArrayOf(0x12, 0x73),
            "Win+D" to intArrayOf(0x5B, 0x44),
            "Win+R" to intArrayOf(0x5B, 0x52),
            "Ctrl+Shift+Esc" to intArrayOf(0x11, 0x10, 0x1B)
        )
        for ((label, combo) in presets) {
            val presetButton = Button(this)
            presetButton.text = label
            presetButton.textSize = 11f
            presetButton.isAllCaps = false
            presetButton.setTextColor(Color.WHITE)
            presetButton.setBackgroundColor(0xFF2A4C63.toInt())
            presetButton.setPadding(dp(8), 0, dp(8), 0)
            val presetParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                dp(42)
            )
            presetParams.setMargins(dp(2), 0, dp(2), 0)
            keys.addView(presetButton, presetParams)
            presetButton.setOnClickListener { sendCombo(combo) }
        }
        val cadButton = Button(this)
        cadButton.text = "Ctrl+Alt+Del"
        cadButton.textSize = 12f
        cadButton.isAllCaps = false
        cadButton.setTextColor(Color.WHITE)
        cadButton.setOnClickListener {
            val h = handle
            if (h == 0L) {
                status("Нет подключения")
            } else if (!allows(P_SPECIAL)) {
                status("Профиль прав не разрешает Ctrl+Alt+Del")
            } else {
                Native.specialKey(h, 1)
                status("Отправлено Ctrl+Alt+Del")
            }
        }
        keys.addView(cadButton, LinearLayout.LayoutParams(dp(120), dp(40)))
        scroll.addView(keys)
        keysScroll = scroll
        root.addView(
            scroll,
            LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            )
        )

        // Нижняя панель: у всех кнопок одинаковая ширина, поэтому ничего не «сползает».
        val bottom = LinearLayout(this)
        bottom.orientation = LinearLayout.HORIZONTAL
        modeButton = panelButton(ScreenView.Mode.TOUCH.title)
        modeButton.setOnClickListener {
            val modes = ScreenView.Mode.values()
            val next = modes[(screenView.mode.ordinal + 1) % modes.size]
            applyMode(next)
        }
        bottom.addView(modeButton, LinearLayout.LayoutParams(0, dp(46), 1f))

        val keyboardButton = panelButton("⌨ Ввод")
        keyboardButton.setOnClickListener { showKeyboard() }
        bottom.addView(keyboardButton, LinearLayout.LayoutParams(0, dp(46), 1f))

        val clipboardButton = panelButton("📋 Буфер")
        clipboardButton.setOnClickListener { sendClipboard() }
        bottom.addView(clipboardButton, LinearLayout.LayoutParams(0, dp(46), 1f))

        val keysToggle = panelButton("Клавиши ⌨")
        keysToggle.setOnClickListener {
            keysScroll.visibility =
                if (keysScroll.visibility == View.VISIBLE) View.GONE else View.VISIBLE
        }
        bottom.addView(keysToggle, LinearLayout.LayoutParams(0, dp(46), 1f))

        soundButton = panelButton("🔊 Звук")
        soundButton.setOnClickListener {
            val h = handle
            soundOn = !soundOn
            soundButton.text = if (soundOn) "🔊 Звук" else "🔇 Звук"
            audioBox.isChecked = soundOn
            if (h != 0L) {
                Native.setAudio(h, soundOn)
            }
        }
        bottom.addView(soundButton, LinearLayout.LayoutParams(0, dp(44), 1f))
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

        // Если окно пересоздали, а сеанс живой — подхватываем его обратно.
        restoreSession()

        // Папка для принятых файлов и опрос сообщений о передаче.
        val dir = receivedDir()
        dir.mkdirs()
        Native.setFilesDir(dir.absolutePath.toByteArray(Charsets.UTF_8))
        startFileEventLoop()

        // Восстанавливаем сохранённые состояния.
        soundOn = audioBox.isChecked
        startAudioLoop()
        soundButton.text = if (soundOn) "🔊 Звук" else "🔇 Звук"
        applyMode(ScreenView.Mode.TOUCH)
        setWarningHidden(prefs().getBoolean("warning_hidden", false))
        renderHistory()
        fillLastTarget()
    }

    override fun onResume() {
        super.onResume()
        // В полноэкранном режиме системные панели прячем заново после возврата в приложение.
        if (fullscreen) setFullscreen(true)
        // Сеанс мог остаться живым, пока приложение было свёрнуто.
        restoreSession()
        // На Android 13+ без разрешения система не покажет уведомление сеанса.
        askNotifications()
    }

    private fun askNotifications() {
        if (android.os.Build.VERSION.SDK_INT < 33) return
        if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
            PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        if (prefs().getBoolean("asked_notifications", false)) return
        prefs().edit().putBoolean("asked_notifications", true).apply()
        try {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 4713)
        } catch (t: Throwable) {
            // отказ не мешает работе
        }
    }

    // ------------------------------------------------------------------
    // Вспомогательные элементы интерфейса
    // ------------------------------------------------------------------

    private fun dp(value: Int): Int = (value * resources.displayMetrics.density).toInt()

    private fun prefs() = getSharedPreferences("freodesk", Context.MODE_PRIVATE)

    // ------------------------------------------------------------------
    // Профиль прав от удалённого компьютера
    // ------------------------------------------------------------------

    /** Маска прав сессии; -1 — прав пока нет (соединение не установлено). */
    private fun perms(): Int {
        val h = handle
        if (h == 0L) return -1
        return try {
            Native.permissions(h) and 0xFFFF
        } catch (t: Throwable) {
            -1
        }
    }

    private fun allows(flag: Int): Boolean {
        val mask = perms()
        return mask < 0 || (mask and flag) != 0
    }

    private fun profileTitle(): String? {
        val h = handle
        if (h == 0L) return null
        val packed = try {
            Native.permissions(h)
        } catch (t: Throwable) {
            return null
        }
        if (packed < 0) return null
        val kind = packed ushr 16
        if (kind == PROFILE_FULL || kind == PROFILE_CUSTOM) return null
        return when (kind) {
            PROFILE_VIEW_ONLY -> "права: только просмотр"
            PROFILE_CONTROL -> "права: управление"
            PROFILE_FILES_ONLY -> "права: только файлы"
            PROFILE_PRINT_ONLY -> "права: только печать"
            else -> null
        }
    }

    private fun status(text: String) {
        statusText.text = text
        lastStatus = text
    }

    private fun setWarningHidden(hidden: Boolean) {
        prefs().edit().putBoolean("warning_hidden", hidden).apply()
        warningText.visibility = if (hidden) View.GONE else View.VISIBLE
        warningButton.text =
            if (hidden) "Показывать предупреждение безопасности" else "Скрыть предупреждение безопасности"
    }

    /** Полноэкранный режим: прячем панель подключения и растягиваем картинку на весь экран. */
    @Suppress("DEPRECATION")
    private fun setFullscreen(on: Boolean) {
        fullscreen = on
        connectPanel.visibility = if (on) View.GONE else View.VISIBLE
        warningText.visibility =
            if (on || prefs().getBoolean("warning_hidden", false)) View.GONE else View.VISIBLE
        screenView.fillMode = on
        fullscreenButton.text = if (on) "⛶ Выйти" else "⛶ Экран"

        if (on) {
            window.addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN)
            window.decorView.systemUiVisibility = (
                View.SYSTEM_UI_FLAG_FULLSCREEN
                    or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                    or View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                    or View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                    or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                    or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                )
        } else {
            window.clearFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN)
            window.decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_LAYOUT_STABLE
        }
    }

    /** Кнопка нижней панели: одна строка, мелкий шрифт, без обрезки подписи. */
    private fun panelButton(label: String): Button {
        val button = Button(this)
        button.text = label
        button.textSize = 10f
        button.isAllCaps = false
        button.setTextColor(Color.WHITE)
        button.maxLines = 1
        button.isSingleLine = true
        button.ellipsize = TextUtils.TruncateAt.END
        button.includeFontPadding = false
        button.minHeight = 0
        button.minimumHeight = 0
        button.minWidth = 0
        button.minimumWidth = 0
        button.setPadding(dp(2), 0, dp(2), 0)
        return button
    }

    private fun addKeyButton(parent: LinearLayout, label: String, vk: Int, sticky: Boolean) {
        val button = Button(this)
        button.text = label
        button.textSize = 11f
        button.isAllCaps = false
        button.maxLines = 1
        button.isSingleLine = true
        button.includeFontPadding = false
        button.minWidth = 0
        button.minimumWidth = 0
        button.setPadding(dp(8), 0, dp(8), 0)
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

    /** Отправить сочетание: модификаторы, клавиша, отпускание в обратном порядке. */
    private fun sendCombo(vks: IntArray) {
        val h = handle
        if (h == 0L) {
            status("Нет подключения")
            return
        }
        if (vks.isEmpty()) return
        if (!allows(P_CONTROL)) {
            status("Профиль прав не разрешает управление")
            return
        }
        releaseModifiers()
        val modifiers = vks.dropLast(1)
        val key = vks.last()
        for (modifier in modifiers) {
            Native.keyEvent(h, modifier, true, 0)
        }
        Native.keyEvent(h, key, true, 0)
        Native.keyEvent(h, key, false, 0)
        for (modifier in modifiers.reversed()) {
            Native.keyEvent(h, modifier, false, 0)
        }
    }

    private fun sendKey(vk: Int) {
        val h = handle
        if (h == 0L) return
        if (!allows(P_CONTROL)) {
            status("Профиль прав не разрешает управление")
            return
        }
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

    private fun hideKeyboard() {
        val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
        imm.hideSoftInputFromWindow(window.decorView.windowToken, 0)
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

    /** Переключить режим экрана и сообщить хосту, нужно ли управление. */
    private fun applyMode(mode: ScreenView.Mode) {
        if (
            (mode == ScreenView.Mode.TOUCH || mode == ScreenView.Mode.TRACKPAD) &&
            !allows(P_CONTROL)
        ) {
            status("Профиль прав не разрешает управление: остаётся просмотр")
            screenView.mode = ScreenView.Mode.VIEW
            modeButton.text = ScreenView.Mode.VIEW.title
            return
        }
        screenView.mode = mode
        modeButton.text = mode.title
        val h = handle
        val wantsControl = mode == ScreenView.Mode.TOUCH || mode == ScreenView.Mode.TRACKPAD
        if (h != 0L) {
            Native.setControl(h, wantsControl)
            refreshStatus()
        }
    }

    /** Строка состояния: размер экрана, режим и состояние управления. */
    private fun refreshStatus() {
        val parts = ArrayList<String>()
        if (screenLabel.isNotEmpty()) {
            parts.add(screenLabel)
        }
        parts.add("режим: " + screenView.mode.title)
        val h = handle
        profileTitle()?.let { parts.add(it) }
        if (h == 0L) {
            parts.add("не подключено")
        } else if (screenView.mode == ScreenView.Mode.VIEW || screenView.mode == ScreenView.Mode.ZOOM) {
            parts.add("управление не отправляется")
        } else if (!Native.inputAllowed(h)) {
            parts.add("ввод заблокирован владельцем")
        } else if (Native.ownerLocal(h)) {
            parts.add("владелец управляет")
        } else {
            parts.add("управление активно")
        }
        val text = parts.joinToString(" · ")
        if (text != lastStatus) {
            lastStatus = text
            statusText.text = text
        }
    }

    // ------------------------------------------------------------------
    // Файлы
    // ------------------------------------------------------------------

    private fun receivedDir(): File =
        getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS) ?: filesDir

    /** Показывает сообщения о передаче файлов из ядра. */
    private fun startFileEventLoop() {
        if (fileEventsRunning.get() == false) return
        val thread = Thread {
            while (fileEventsRunning.get()) {
                val text = try {
                    Native.pollFileEvent()
                } catch (t: Throwable) {
                    null
                }
                if (text.isNullOrEmpty()) {
                    Thread.sleep(300)
                    continue
                }
                ui.post { status(text) }
            }
        }
        thread.isDaemon = true
        thread.start()
    }

    private fun pickFile() {
        if (handle == 0L) {
            status("Сначала подключитесь к компьютеру")
            return
        }
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT)
        intent.addCategory(Intent.CATEGORY_OPENABLE)
        intent.type = "*/*"
        try {
            startActivityForResult(intent, PICK_FILE)
        } catch (t: Throwable) {
            status("Не удалось открыть выбор файла")
        }
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == PICK_TREE) {
            if (resultCode != RESULT_OK) return
            val tree = data?.data ?: return
            try {
                contentResolver.takePersistableUriPermission(
                    tree,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION
                )
            } catch (ignored: Throwable) {
            }
            prefs().edit().putString("browse_uri", tree.toString()).apply()
            val rootId = try {
                DocumentsContract.getTreeDocumentId(tree)
            } catch (t: Throwable) {
                status("Не удалось открыть папку")
                return
            }
            showFolder(rootId, "Папки телефона")
            return
        }
        if (requestCode != PICK_FILE || resultCode != RESULT_OK) return
        val uri = data?.data ?: return
        val h = handle
        if (h == 0L) {
            status("Нет подключения")
            return
        }
        if (!allows(P_FILES)) {
            status("Профиль прав не разрешает передачу файлов")
            return
        }
        val uriCopy = uri
        Thread {
            var id = 0
            var sent = false
            try {
                var name = "файл"
                var size = 0L
                contentResolver.query(uriCopy, null, null, null, null)?.use { cursor ->
                    if (cursor.moveToFirst()) {
                        val nameIndex = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                        val sizeIndex = cursor.getColumnIndex(OpenableColumns.SIZE)
                        if (nameIndex >= 0) name = cursor.getString(nameIndex) ?: name
                        if (sizeIndex >= 0) size = cursor.getLong(sizeIndex)
                    }
                }
                id = Native.sendFileStart(h, name.toByteArray(Charsets.UTF_8), size)
                if (id == 0) {
                    ui.post { status("Не удалось начать отправку файла") }
                    return@Thread
                }
                ui.post {
                    status(
                        if (size > 0) {
                            "Отправка «$name» (" + formatSize(size) + ")…"
                        } else {
                            "Отправка «$name»…"
                        }
                    )
                }
                // Куски по 16 КБ с паузой: канал не забивается, управление
                // и просмотр экрана остаются отзывчивыми, память не растёт.
                var total = 0L
                var lastReport = 0L
                contentResolver.openInputStream(uriCopy)?.use { input ->
                    val buffer = ByteArray(16 * 1024)
                    while (true) {
                        if (!Native.isConnected(h)) break
                        val read = input.read(buffer)
                        if (read <= 0) break
                        val chunk = if (read == buffer.size) buffer else buffer.copyOf(read)
                        if (!Native.sendFileChunk(h, id, chunk)) break
                        total += read
                        if (total - lastReport >= 2 * 1024 * 1024) {
                            lastReport = total
                            val done = if (size > 0) {
                                " (" + (total * 100 / size) + "%)"
                            } else {
                                ""
                            }
                            ui.post { status("Отправка «$name»: " + formatSize(total) + done) }
                        }
                        Thread.sleep(3)
                    }
                }
                sent = total > 0
                if (sent) {
                    Native.sendFileEnd(h, id)
                    ui.post { status("Файл отправлен: $name (" + formatSize(total) + ")") }
                } else {
                    Native.sendFileCancel(h, id)
                    ui.post { status("Отправка прервана: $name") }
                }
            } catch (t: Throwable) {
                if (id != 0) {
                    try {
                        Native.sendFileCancel(h, id)
                    } catch (ignored: Throwable) {
                    }
                }
                ui.post { status("Ошибка отправки файла: " + (t.message ?: t.javaClass.simpleName)) }
            }
        }.apply { isDaemon = true }.start()
    }

    // ------------------------------------------------------------------
    // Обзор папок телефона (как в файловом менеджере)
    // ------------------------------------------------------------------

    /** Элемент папки: идентификатор документа, имя, признак папки и размер. */
    private class Node(
        val docId: String,
        val name: String,
        val isDir: Boolean,
        val size: Long
    )

    /** Корневая папка, выбранная системным диалогом (без сторонних библиотек). */
    private fun treeUri(): Uri? {
        val saved = prefs().getString("browse_uri", "") ?: ""
        if (saved.isEmpty()) return null
        return try {
            Uri.parse(saved)
        } catch (t: Throwable) {
            null
        }
    }

    /** Открыть встроенный обзор папок с последнего места. */
    private fun browseFolders() {
        val tree = treeUri()
        if (tree == null) {
            chooseFolder()
            return
        }
        val rootId = try {
            DocumentsContract.getTreeDocumentId(tree)
        } catch (t: Throwable) {
            chooseFolder()
            return
        }
        showFolder(rootId, "Папки телефона")
    }

    /** Выбрать корневую папку для обзора (системный диалог выбора папки). */
    private fun chooseFolder() {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
        intent.addFlags(
            Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
        )
        try {
            startActivityForResult(intent, PICK_TREE)
        } catch (t: Throwable) {
            status("Система не даёт выбрать папку — воспользуйтесь «Отправить файл»")
        }
    }

    /** Содержимое папки: сначала подпапки, затем файлы. */
    private fun childrenOf(parentDocId: String): List<Node> {
        val tree = treeUri() ?: return emptyList()
        val list = ArrayList<Node>()
        val childrenUri =
            DocumentsContract.buildChildDocumentsUriUsingTree(tree, parentDocId)
        try {
            contentResolver.query(
                childrenUri,
                arrayOf(
                    DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                    DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                    DocumentsContract.Document.COLUMN_MIME_TYPE,
                    DocumentsContract.Document.COLUMN_SIZE
                ),
                null,
                null,
                null
            )?.use { cursor ->
                while (cursor.moveToNext()) {
                    val docId = cursor.getString(0) ?: continue
                    val name = cursor.getString(1) ?: "без имени"
                    val mime = cursor.getString(2) ?: ""
                    val size = if (cursor.isNull(3)) 0L else cursor.getLong(3)
                    list.add(
                        Node(
                            docId,
                            name,
                            mime == DocumentsContract.Document.MIME_TYPE_DIR,
                            size
                        )
                    )
                }
            }
        } catch (t: Throwable) {
            status("Не удалось прочитать папку: " + (t.message ?: "нет доступа"))
        }
        return list
    }

    /** Показать папку списком: тап по папке — вход, тап по файлу — отправка. */
    private fun showFolder(docId: String, title: String) {
        val children = childrenOf(docId)
        if (children.isEmpty()) {
            status("В этой папке пусто")
            return
        }
        val folders = children.filter { it.isDir }.sortedBy { it.name.lowercase() }
        val files = children.filter { !it.isDir }.sortedBy { it.name.lowercase() }
        val items = folders + files
        val titles = items.map { node ->
            if (node.isDir) {
                "📁 " + node.name
            } else {
                "📄 " + node.name + "  ·  " + formatSize(node.size)
            }
        }.toTypedArray()
        AlertDialog.Builder(this)
            .setTitle(title)
            .setItems(titles) { _, which ->
                val node = items[which]
                if (node.isDir) {
                    showFolder(node.docId, node.name)
                } else {
                    sendDocument(node)
                }
            }
            .setNeutralButton("Другая папка") { _, _ -> chooseFolder() }
            .setPositiveButton("Закрыть", null)
            .show()
    }

    /** Отправить файл, выбранный в обзорe папок. */
    private fun sendDocument(node: Node) {
        val h = handle
        if (h == 0L) {
            status("Сначала подключитесь к компьютеру")
            return
        }
        if (!allows(P_FILES)) {
            status("Профиль прав не разрешает передачу файлов")
            return
        }
        val tree = treeUri() ?: return
        val uri = DocumentsContract.buildDocumentUriUsingTree(tree, node.docId)
        val name = node.name
        val size = node.size
        Thread {
            var id = 0
            try {
                id = Native.sendFileStart(h, name.toByteArray(Charsets.UTF_8), size)
                if (id == 0) {
                    ui.post { status("Не удалось начать отправку файла") }
                    return@Thread
                }
                var total = 0L
                var lastReport = 0L
                contentResolver.openInputStream(uri)?.use { input ->
                    val buffer = ByteArray(16 * 1024)
                    while (true) {
                        if (!Native.isConnected(h)) break
                        val read = input.read(buffer)
                        if (read <= 0) break
                        val chunk = if (read == buffer.size) buffer else buffer.copyOf(read)
                        if (!Native.sendFileChunk(h, id, chunk)) break
                        total += read
                        if (total - lastReport >= 2 * 1024 * 1024) {
                            lastReport = total
                            ui.post { status("Отправка «$name»: " + formatSize(total)) }
                        }
                        Thread.sleep(3)
                    }
                }
                if (total > 0) {
                    Native.sendFileEnd(h, id)
                    ui.post { status("Файл отправлен: $name (" + formatSize(total) + ")") }
                } else {
                    Native.sendFileCancel(h, id)
                    ui.post { status("Отправка прервана: $name") }
                }
            } catch (t: Throwable) {
                if (id != 0) {
                    try {
                        Native.sendFileCancel(h, id)
                    } catch (ignored: Throwable) {
                    }
                }
                ui.post { status("Ошибка отправки: " + (t.message ?: t.javaClass.simpleName)) }
            }
        }.apply { isDaemon = true }.start()
    }

    private fun showReceivedFiles() {
        val dir = receivedDir()
        val files = dir.listFiles()?.filter { it.isFile }?.sortedByDescending { it.lastModified() }
            ?: emptyList()
        if (files.isEmpty()) {
            status("Принятых файлов пока нет")
            return
        }
        val titles = files.map { "${it.name} — ${formatSize(it.length())}" }.toTypedArray()
        AlertDialog.Builder(this)
            .setTitle("Принятые файлы")
            .setMessage("Нажмите файл, чтобы сохранить его в «Загрузки/Free-Desk».")
            .setItems(titles) { _, which ->
                saveToDownloads(files[which])
            }
            .setPositiveButton("Закрыть", null)
            .show()
    }

    /** Копирует принятый файл в общую папку «Загрузки», чтобы он был виден везде. */
    private fun saveToDownloads(file: File) {
        Thread {
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    val values = ContentValues()
                    values.put(MediaStore.MediaColumns.DISPLAY_NAME, file.name)
                    values.put(MediaStore.MediaColumns.MIME_TYPE, "application/octet-stream")
                    values.put(
                        MediaStore.MediaColumns.RELATIVE_PATH,
                        Environment.DIRECTORY_DOWNLOADS + "/Free-Desk"
                    )
                    val uri = contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                    if (uri != null) {
                        contentResolver.openOutputStream(uri)?.use { out ->
                            file.inputStream().use { input -> input.copyTo(out) }
                        }
                        ui.post { status("Сохранено в Загрузки/Free-Desk: " + file.name) }
                        return@Thread
                    }
                }
                ui.post { status("Файл лежит здесь: " + file.absolutePath) }
            } catch (t: Throwable) {
                ui.post { status("Не удалось сохранить файл: " + t.message) }
            }
        }.apply { isDaemon = true }.start()
    }

    private fun formatSize(bytes: Long): String {
        if (bytes < 1024) return "$bytes Б"
        val kb = bytes / 1024.0
        if (kb < 1024) return String.format("%.1f КБ", kb)
        val mb = kb / 1024.0
        if (mb < 1024) return String.format("%.1f МБ", mb)
        return String.format("%.2f ГБ", mb / 1024.0)
    }

    // ------------------------------------------------------------------
    // Звук с компьютера
    // ------------------------------------------------------------------

    /**
     * Постоянный поток звука: забирает куски из ядра и проигрывает через AudioTrack.
     * Живёт всё время работы приложения и просто ждёт, когда будет подключение
     * и включённая галочка «Звук» — так нет гонок при переподключении.
     */
    private fun startAudioLoop() {
        if (audioThread?.isAlive == true) return
        val thread = Thread {
            var track: AudioTrack? = null
            var rate = 0
            var channels = 0
            while (audioRunning.get()) {
                val h = handle
                if (h == 0L || !soundOn) {
                    // Звук выключен или нет подключения — освобождаем плеер.
                    try {
                        track?.stop()
                        track?.release()
                    } catch (t: Throwable) {
                        // уже освобождён
                    }
                    track = null
                    rate = 0
                    channels = 0
                    Thread.sleep(80)
                    continue
                }
                val packet = try {
                    Native.readAudio(h)
                } catch (t: Throwable) {
                    null
                }
                if (packet == null || packet.size < 4) {
                    Thread.sleep(8)
                    continue
                }
                val incomingChannels = packet[0].toInt() and 0xFF
                val incomingRate =
                    (packet[1].toInt() and 0xFF) or ((packet[2].toInt() and 0xFF) shl 8)
                val pcm = packet.copyOfRange(3, packet.size)
                if (track == null || rate != incomingRate || channels != incomingChannels) {
                    try {
                        track?.stop()
                        track?.release()
                    } catch (t: Throwable) {
                        // старый трек уже освобождён
                    }
                    track = createTrack(incomingRate, incomingChannels)
                    rate = incomingRate
                    channels = incomingChannels
                }
                val current = track ?: continue
                try {
                    current.write(pcm, 0, pcm.size)
                } catch (t: Throwable) {
                    try {
                        current.release()
                    } catch (ignored: Throwable) {
                        // ничего
                    }
                    track = null
                }
            }
            try {
                track?.stop()
                track?.release()
            } catch (t: Throwable) {
                // уже освобождён
            }
        }
        thread.isDaemon = true
        audioThread = thread
        thread.start()
    }

    private fun createTrack(sampleRate: Int, channels: Int): AudioTrack? {
        return try {
            val mask =
                if (channels >= 2) AudioFormat.CHANNEL_OUT_STEREO else AudioFormat.CHANNEL_OUT_MONO
            val minBuffer = AudioTrack.getMinBufferSize(
                sampleRate,
                mask,
                AudioFormat.ENCODING_PCM_16BIT
            )
            if (minBuffer <= 0) return null
            val track = AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                        .build()
                )
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(sampleRate)
                        .setChannelMask(mask)
                        .build()
                )
                .setBufferSizeInBytes(minBuffer * 2)
                .setTransferMode(AudioTrack.MODE_STREAM)
                .build()
            track.play()
            track
        } catch (t: Throwable) {
            null
        }
    }

    // ------------------------------------------------------------------
    // История подключений
    // ------------------------------------------------------------------

    private fun loadHistory(): List<String> {
        val raw = prefs().getString("history", "") ?: ""
        return raw.split('\n').map { it.trim() }.filter { it.isNotEmpty() }
    }

    private fun saveHistory(items: List<String>) {
        prefs().edit().putString("history", items.take(8).joinToString("\n")).apply()
        renderHistory()
    }

    private fun remember(entry: String) {
        val trimmed = entry.trim()
        if (trimmed.isEmpty()) return
        val list = loadHistory().filter { it != trimmed }.toMutableList()
        list.add(0, trimmed)
        saveHistory(list)
    }

    private fun renderHistory() {
        val items = loadHistory()
        historyRow.removeAllViews()
        historyScroll.visibility = if (items.isEmpty()) View.GONE else View.VISIBLE
        for (item in items) {
            val chip = Button(this)
            chip.text = item
            chip.textSize = 11f
            chip.isAllCaps = false
            chip.setTextColor(Color.WHITE)
            chip.setBackgroundColor(0xFF262D37.toInt())
            chip.setPadding(dp(8), 0, dp(8), 0)
            val lp = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                dp(38)
            )
            lp.setMargins(dp(2), dp(2), dp(2), dp(2))
            chip.setOnClickListener {
                targetEdit.setText(item)
                targetEdit.setSelection(targetEdit.text.length)
                if (handle == 0L) toggleConnection()
            }
            historyRow.addView(chip, lp)
        }
    }

    private fun fillLastTarget() {
        if (targetEdit.text.isNotEmpty()) return
        val last = prefs().getString("last_target", "") ?: ""
        if (last.isNotEmpty()) {
            targetEdit.setText(last)
            targetEdit.setSelection(targetEdit.text.length)
        }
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

    /** Кнопка «Подключиться / Отключиться»: ручное действие пользователя. */
    private fun toggleConnection() {
        if (handle != 0L) {
            disconnect("Отключено пользователем", true)
            return
        }
        reconnectLeft = RECONNECT_TRIES
        beginConnect()
    }

    /** Собственно подключение (используется и при автоматическом переподключении). */
    private fun beginConnect() {
        if (isFinishing || isDestroyed) return
        if (handle != 0L) return
        val target = targetEdit.text.toString().trim()
        if (target.isEmpty()) {
            status("Укажите ID компьютера или IP-адрес")
            return
        }
        val pinText = pinEdit.text.toString().trim()
        val pinBytes = if (pinText.length >= 4) pinText.toByteArray(Charsets.UTF_8) else null
        // Имя устройства видно на компьютере в истории подключений и в запросе доступа.
        val model = (android.os.Build.MANUFACTURER + " " + android.os.Build.MODEL).trim()
        val deviceName = "Телефон $model"
        val name = deviceName.toByteArray(Charsets.UTF_8)
        val digits = target.replace(" ", "").replace("-", "")
        val isId = digits.length == 9 && digits.all { it.isDigit() }

        val newHandle: Long
        if (isId) {
            val serverText = prefs().getString("server", "") ?: ""
            if (serverText.trim().isEmpty()) {
                status("Для подключения по ID укажите свой сервер (⚙). В локальной сети подключайтесь по IP.")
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
            val reason = "Ошибка: " + if (err.isEmpty()) "не удалось начать подключение" else err
            if (reconnectLeft > 0 && targetEdit.text.isNotEmpty()) {
                scheduleReconnect(reason)
            } else {
                status(reason)
            }
            return
        }
        handle = newHandle
        liveHandle = newHandle
        liveTarget = target
        reconnectLeft = RECONNECT_TRIES
        connectButton.text = "Отключиться"
        SessionService.start(this, target)
        soundOn = audioBox.isChecked
        soundButton.text = if (soundOn) "🔊 Звук" else "🔇 Звук"
        applyMode(if (controlBox.isChecked) ScreenView.Mode.TOUCH else ScreenView.Mode.VIEW)
        Native.setAudio(newHandle, soundOn)
        status("Подключение…")
        prefs().edit().putString("last_target", target).apply()
        remember(target)
        hideKeyboard()
        targetEdit.clearFocus()
        pinEdit.clearFocus()
        startFrameLoop()
    }

    private fun disconnect(reason: String, manual: Boolean = false) {
        val h = handle
        handle = 0L
        liveHandle = 0L
        if (h != 0L) {
            releaseModifiers()
            Native.disconnect(h)
        }
        running.set(false)
        frameThread = null
        connectButton.text = "Подключиться"
        screenLabel = ""
        if (manual) {
            reconnectLeft = 0
        }
        SessionService.stop(this)
        if (manual || reconnectLeft <= 0 || targetEdit.text.isEmpty()) {
            status(reason)
            return
        }
        scheduleReconnect(reason)
    }

    /** Повторить подключение через полторы секунды (до трёх раз подряд). */
    private fun scheduleReconnect(reason: String) {
        reconnectLeft -= 1
        val attempt = RECONNECT_TRIES - reconnectLeft
        status("$reason · переподключение ($attempt из $RECONNECT_TRIES)…")
        ui.postDelayed({
            if (handle == 0L && targetEdit.text.isNotEmpty()) {
                beginConnect()
            }
        }, RECONNECT_DELAY_MS)
    }

    /** Подхватить сеанс, который остался живым после пересоздания окна. */
    private fun restoreSession() {
        val live = liveHandle
        if (live == 0L || handle != 0L) return
        if (!Native.isConnected(live)) {
            liveHandle = 0L
            return
        }
        handle = live
        reconnectLeft = RECONNECT_TRIES
        connectButton.text = "Отключиться"
        if (liveTarget.isNotEmpty() && targetEdit.text.isEmpty()) {
            targetEdit.setText(liveTarget)
        }
        applyMode(if (controlBox.isChecked) ScreenView.Mode.TOUCH else ScreenView.Mode.VIEW)
        Native.setAudio(live, soundOn)
        startFrameLoop()
        status("Сеанс продолжается")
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
                            screenView.setRemoteCursor(cursorX, cursorY)
                            if (width > 0 && height > 0) {
                                screenLabel = "Экран ${width}×${height}"
                            }
                            refreshStatus()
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
        audioRunning.set(false)
        disconnect("Приложение закрыто", true)
        super.onDestroy()
    }
}
