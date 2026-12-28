//! Эмуляция ввода Windows и чтение состояния курсора.
//!
//! Используется SendInput: события попадают в системную очередь ввода,
//! поэтому работают системные сочетания (Alt+Tab, Ctrl+C/V, Win+…) и
//! эмуляция учитывается системой так же, как физический ввод.

#![allow(dead_code)]

use freodesk_core::protocol::{cursor_shape, mouse_button};

#[cfg(windows)]
mod platform {
    use super::{cursor_shape, mouse_button};
    use std::mem::size_of;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
        MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorInfo, GetCursorPos, GetSystemMetrics, LoadCursorW, SetCursorPos, CURSORINFO,
        HCURSOR, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_HELP, IDC_IBEAM, IDC_NO, IDC_SIZENESW,
        IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IDC_SIZEALL, IDC_WAIT, SM_CXVIRTUALSCREEN,
        SM_CXSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };

    fn send(inputs: &[INPUT]) -> bool {
        unsafe { SendInput(inputs, size_of::<INPUT>() as i32) > 0 }
    }

    fn mouse_input(dx: i32, dy: i32, data: u32, flags: u32) -> INPUT {
        let mut inp = INPUT::default();
        inp.r#type = INPUT_MOUSE;
        let mi = MOUSEINPUT {
            dx,
            dy,
            mouseData: data,
            dwFlags: MOUSE_EVENT_FLAGS(flags),
            time: 0,
            dwExtraInfo: 0,
        };
        unsafe {
            inp.Anonymous.mi = mi;
        }
        inp
    }

    fn key_input(vk: u16, scan: u16, flags: u32) -> INPUT {
        let mut inp = INPUT::default();
        inp.r#type = INPUT_KEYBOARD;
        let ki = KEYBDINPUT {
            wVk: VIRTUAL_KEY(vk),
            wScan: scan,
            dwFlags: KEYBD_EVENT_FLAGS(flags),
            time: 0,
            dwExtraInfo: 0,
        };
        unsafe {
            inp.Anonymous.ki = ki;
        }
        inp
    }

    pub fn screen_size() -> (i32, i32) {
        unsafe {
            let w = GetSystemMetrics(SM_CXSCREEN).max(1);
            let h = GetSystemMetrics(SM_CYSCREEN).max(1);
            (w, h)
        }
    }

    /// Переместить курсор в абсолютные координаты экрана.
    ///
    /// Координаты приходят в пикселях захваченного (основного) экрана, а SendInput
    /// ждёт нормализованные значения по всему виртуальному рабочему столу —
    /// поэтому учитываем смещение и размер виртуального экрана (мультимониторность, DPI).
    pub fn move_mouse(x: i32, y: i32) -> bool {
        let (sw, sh) = screen_size();
        let (vx, vy, vw, vh) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN) as i64,
                GetSystemMetrics(SM_YVIRTUALSCREEN) as i64,
                GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as i64,
                GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as i64,
            )
        };
        let px = x.clamp(0, sw - 1) as i64;
        let py = y.clamp(0, sh - 1) as i64;
        let nx = ((px - vx) * 65535 / (vw - 1).max(1)) as i32;
        let ny = ((py - vy) * 65535 / (vh - 1).max(1)) as i32;
        send(&[mouse_input(
            nx,
            ny,
            0,
            MOUSEEVENTF_MOVE.0 | MOUSEEVENTF_ABSOLUTE.0 | MOUSEEVENTF_VIRTUALDESK.0,
        )])
    }

    pub fn mouse_button_event(button: u8, down: bool) -> bool {
        let flags = match (button, down) {
            (mouse_button::LEFT, true) => MOUSEEVENTF_LEFTDOWN.0,
            (mouse_button::LEFT, false) => MOUSEEVENTF_LEFTUP.0,
            (mouse_button::RIGHT, true) => MOUSEEVENTF_RIGHTDOWN.0,
            (mouse_button::RIGHT, false) => MOUSEEVENTF_RIGHTUP.0,
            (mouse_button::MIDDLE, true) => MOUSEEVENTF_MIDDLEDOWN.0,
            (mouse_button::MIDDLE, false) => MOUSEEVENTF_MIDDLEUP.0,
            _ => return false,
        };
        send(&[mouse_input(0, 0, 0, flags)])
    }

    /// `delta` — в «щелчках» колеса (1 = один щелчок вверх).
    pub fn mouse_wheel(delta: i16) -> bool {
        let data = (delta as i32) * 120;
        send(&[mouse_input(0, 0, data as u32, MOUSEEVENTF_WHEEL.0)])
    }

    pub fn key_event(vk_code: u16, down: bool, unicode: Option<char>) -> bool {
        let flags = if down { 0 } else { KEYEVENTF_KEYUP.0 };
        if let Some(ch) = unicode {
            let mut units = [0u16; 2];
            let encoded = ch.encode_utf16(&mut units);
            let mut inputs = Vec::with_capacity(encoded.len() * 2);
            for u in encoded.iter() {
                inputs.push(key_input(0, *u, KEYEVENTF_UNICODE.0 | flags));
                inputs.push(key_input(0, *u, KEYEVENTF_UNICODE.0 | KEYEVENTF_KEYUP.0));
            }
            return send(&inputs);
        }
        send(&[key_input(vk_code, 0, flags)])
    }

    /// Нажать/отпустить клавишу по физическому скан-коду.
    ///
    /// Так же работает физическая клавиатура: агент применяет свою раскладку,
    /// поэтому сочетания ведут себя одинаково на разных машинах.
    pub fn scan_key(scan_code: u16, extended: bool, down: bool) -> bool {
        let mut flags = KEYEVENTF_SCANCODE.0;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY.0;
        }
        if !down {
            flags |= KEYEVENTF_KEYUP.0;
        }
        send(&[key_input(0, scan_code, flags)])
    }

    /// Служебная комбинация Ctrl+Alt+Del.
    ///
    /// Обычные программы не могут её эмулировать (Windows блокирует это намеренно),
    /// поэтому используется системный API `SendSAS`: он работает, если Free-Desk
    /// запущен от имени администратора или службой. Если прав не хватает —
    /// сообщаем об этом и всё равно пробуем обычную эмуляцию.
    pub fn send_sas() -> Result<(), String> {
        #[link(name = "sas")]
        extern "system" {
            fn SendSAS(as_user: i32);
        }
        unsafe {
            SendSAS(0);
        }
        // Отдельного кода возврата у SendSAS нет; проверяем, что ввод вообще проходит.
        if send(&[
            key_input(0x11, 0, 0),
            key_input(0x12, 0, 0),
            key_input(0x2E, 0, 0),
            key_input(0x2E, 0, KEYEVENTF_KEYUP.0),
            key_input(0x12, 0, KEYEVENTF_KEYUP.0),
            key_input(0x11, 0, KEYEVENTF_KEYUP.0),
        ]) {
            Ok(())
        } else {
            Err("Windows отклонила отправку Ctrl+Alt+Del".to_string())
        }
    }

    /// Позиция системного курсора.
    pub fn cursor_position() -> (i32, i32) {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        (p.x, p.y)
    }

    fn classify(handle: HCURSOR) -> u8 {
        if handle.0.is_null() {
            return 0;
        }
        let table: [(windows::core::PCWSTR, u8); 12] = [
            (IDC_ARROW, cursor_shape::ARROW),
            (IDC_IBEAM, cursor_shape::IBEAM),
            (IDC_HAND, cursor_shape::HAND),
            (IDC_SIZEALL, cursor_shape::SIZE_ALL),
            (IDC_SIZENS, cursor_shape::SIZE_NS),
            (IDC_SIZEWE, cursor_shape::SIZE_WE),
            (IDC_SIZENWSE, cursor_shape::SIZE_NWSE),
            (IDC_SIZENESW, cursor_shape::SIZE_NESW),
            (IDC_CROSS, cursor_shape::CROSSHAIR),
            (IDC_WAIT, cursor_shape::WAIT),
            (IDC_HELP, cursor_shape::HELP),
            (IDC_NO, cursor_shape::NO),
        ];
        for (id, shape) in table {
            if let Ok(h) = unsafe { LoadCursorW(None, id) } {
                if h == handle {
                    return shape;
                }
            }
        }
        cursor_shape::ARROW
    }

    /// Позиция и форма курсора (для синхронизации курсоров на клиенте).
    pub fn cursor_info() -> (i32, i32, u8) {
        let (x, y) = cursor_position();
        let mut ci = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            let _ = GetCursorInfo(&mut ci);
        }
        let shape = if !ci.hCursor.0.is_null() {
            classify(ci.hCursor)
        } else {
            cursor_shape::ARROW
        };
        (x, y, shape)
    }

    pub fn set_cursor_position(x: i32, y: i32) {
        unsafe {
            let _ = SetCursorPos(x, y);
        }
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn screen_size() -> (i32, i32) {
        (1920, 1080)
    }
    pub fn move_mouse(_x: i32, _y: i32) -> bool {
        false
    }
    pub fn mouse_button_event(_button: u8, _down: bool) -> bool {
        false
    }
    pub fn mouse_wheel(_delta: i16) -> bool {
        false
    }
    pub fn key_event(_vk_code: u16, _down: bool, _unicode: Option<char>) -> bool {
        false
    }
    pub fn scan_key(_scan_code: u16, _extended: bool, _down: bool) -> bool {
        false
    }
    pub fn send_sas() -> Result<(), String> {
        Err("отправка Ctrl+Alt+Del поддерживается только на Windows".to_string())
    }
    pub fn cursor_position() -> (i32, i32) {
        (0, 0)
    }
    pub fn cursor_info() -> (i32, i32, u8) {
        (0, 0, 0)
    }
    pub fn set_cursor_position(_x: i32, _y: i32) {}
}

pub use platform::{
    cursor_info, cursor_position, key_event, mouse_button_event, mouse_wheel, move_mouse, scan_key,
    send_sas,
};
