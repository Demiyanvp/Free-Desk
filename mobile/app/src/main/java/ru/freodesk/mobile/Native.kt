package ru.freodesk.mobile

/**
 * Мост к ядру Free-Desk на Rust (нативная библиотека libfreodesk_mobile.so).
 *
 * Строки передаются как массивы байтов UTF-8, кадры экрана — одним массивом:
 * [8 байт номер кадра][2 ширина][2 высота][2 X курсора][2 Y курсора][1 форма][JPEG].
 */
object Native {

    init {
        System.loadLibrary("freodesk_mobile")
    }

    /** Подключение по 9-значному ID через свой сервер сигналинга. */
    external fun connectById(
        hostId: Int,
        server: ByteArray,
        signalPort: Int,
        relayPort: Int,
        ourId: Int,
        pin: ByteArray?,
        name: ByteArray,
        lanPort: Int
    ): Long

    /** Прямое подключение по IP-адресу в локальной сети. */
    external fun connectLan(
        address: ByteArray,
        ourId: Int,
        pin: ByteArray?,
        name: ByteArray,
        lanPort: Int
    ): Long

    /** Последний полученный кадр или null, если нового кадра нет. */
    external fun recvFrame(handle: Long): ByteArray?

    external fun mouseMove(handle: Long, x: Int, y: Int)

    external fun mouseButton(handle: Long, button: Int, down: Boolean)

    external fun wheel(handle: Long, delta: Int)

    external fun keyEvent(handle: Long, vk: Int, down: Boolean, unicode: Int)

    external fun textInput(handle: Long, text: ByteArray)

    external fun setClipboard(handle: Long, text: ByteArray)

    /** Служебная комбинация: 1 — Ctrl+Alt+Del. */
    external fun specialKey(handle: Long, kind: Int)

    /** Клавиша по физическому скан-коду (раскладка применяется на компьютере). */
    external fun scanKey(handle: Long, scanCode: Int, flags: Int, down: Boolean)

    /** Папка для принятых файлов (абсолютный путь в UTF-8). */
    external fun setFilesDir(dir: ByteArray)

    /** Очередное сообщение о передаче файлов или null. */
    external fun pollFileEvent(): String?

    /** Начать отправку файла. Возвращает номер передачи (0 — не удалось). */
    external fun sendFileStart(handle: Long, name: ByteArray, size: Long): Int

    /** Отправить кусок файла. */
    external fun sendFileChunk(handle: Long, id: Int, data: ByteArray): Boolean

    /** Завершить отправку файла. */
    external fun sendFileEnd(handle: Long, id: Int)

    /** Отменить отправку файла. */
    external fun sendFileCancel(handle: Long, id: Int)

    /** Очередной кусок звука: [каналы][частота u16 LE][16-битные отсчёты] или null. */
    external fun readAudio(handle: Long): ByteArray?

    /** Включить или выключить приём звука с компьютера. */
    external fun setAudio(handle: Long, want: Boolean)

    /** Включить (true) или выключить (false) управление с телефона: режим просмотра. */
    external fun setControl(handle: Long, want: Boolean)

    /** Разрешил ли хост управление прямо сейчас (переключатель на плашке сессии). */
    external fun inputAllowed(handle: Long): Boolean

    /** Управляет ли сейчас владелец ПК (перехватил или заблокировал ввод). */
    external fun ownerLocal(handle: Long): Boolean

    external fun disconnect(handle: Long)

    external fun isConnected(handle: Long): Boolean

    /** Текст последней ошибки (пустая строка, если ошибок нет). */
    external fun lastError(): ByteArray

    /** Права сессии: `(код профиля << 16) | маска`, -1 — нет сессии. */
    external fun permissions(handle: Long): Int

    fun lastErrorText(): String {
        return try {
            String(lastError(), Charsets.UTF_8)
        } catch (e: Throwable) {
            ""
        }
    }
}
