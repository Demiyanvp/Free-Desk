//! Определение активности владельца ПК.
//!
//! Основной путь — низкоуровневый хук мыши и клавиатуры (`WH_MOUSE_LL` /
//! `WH_KEYBOARD_LL`). Хук видит каждое событие и **отбрасывает внедрённые**
//! (`LLMHF_INJECTED`): то есть движение мыши удалённой стороной не считается
//! активностью владельца. Благодаря этому перехват срабатывает сразу, даже
//! когда клиент непрерывно двигает курсор.
//!
//! Запасной путь (если хук поставить не удалось) — `GetLastInputInfo`:
//! системный счётчик тиков обновляется при любом вводе, в том числе внедрённом,
//! поэтому там дополнительно требуется, чтобы мы давно ничего не внедряли.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Хук установлен и работает.
static HOOK_READY: AtomicBool = AtomicBool::new(false);
/// Момент последнего «настоящего» (не внедрённого) события ввода.
static LAST_LOCAL_MS: AtomicU64 = AtomicU64::new(0);

/// Поставить хук мыши и клавиатуры в отдельном потоке (один раз за работу программы).
pub fn spawn_hook() {
    #[cfg(windows)]
    {
        let _ = std::thread::Builder::new()
            .name("freodesk-input-hook".to_string())
            .spawn(|| platform::hook_thread());
    }
}

/// Хук работает — значит можно верить отметке локального ввода.
pub fn hook_ready() -> bool {
    HOOK_READY.load(Ordering::SeqCst)
}

/// Отметка последнего настоящего события ввода, мс.
pub fn last_local_ms() -> u64 {
    LAST_LOCAL_MS.load(Ordering::SeqCst)
}

fn mark_local() {
    LAST_LOCAL_MS.store(now_ms(), Ordering::SeqCst);
}

/// Текущее время в миллисекундах от старта системы.
pub fn now_ms() -> u64 {
    #[cfg(windows)]
    {
        platform::now_ms()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

#[cfg(windows)]
fn last_input_tick() -> Option<u32> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // Тип возвращаемого значения у этой функции зависит от версии обёртки,
    // поэтому результат игнорируем: при ошибке dwTime остаётся нулевым.
    unsafe {
        let _ = GetLastInputInfo(&mut info);
    }
    if info.dwTime == 0 {
        None
    } else {
        Some(info.dwTime)
    }
}

#[cfg(not(windows))]
fn last_input_tick() -> Option<u32> {
    None
}

/// Отслеживание активности локального владельца.
pub struct OwnerMonitor {
    prev_tick: Option<u32>,
    prev_local: u64,
}

impl OwnerMonitor {
    pub fn new() -> Self {
        Self {
            prev_tick: last_input_tick(),
            prev_local: last_local_ms(),
        }
    }

    /// Вернуть true, если с момента прошлой проверки владелец сделал ввод.
    pub fn poll_local_input(&mut self) -> bool {
        if hook_ready() {
            let current = last_local_ms();
            let changed = current != 0 && current != self.prev_local;
            self.prev_local = current;
            // Отметка счётчика тиков тоже обновляем, чтобы запасной путь
            // не сработал ложно, если хук внезапно отвалится.
            self.prev_tick = last_input_tick();
            return changed;
        }
        let tick = match last_input_tick() {
            Some(t) => t,
            None => return false,
        };
        let changed = match self.prev_tick {
            Some(prev) => prev != tick,
            None => false,
        };
        self.prev_tick = Some(tick);
        changed
    }

    /// Сколько времени прошло с последнего локального ввода (мс), если известно.
    pub fn has_recent_input(&self) -> bool {
        self.prev_tick.is_some()
    }
}

impl Default for OwnerMonitor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;

    type Hinstance = *mut c_void;
    type Hhook = *mut c_void;

    #[repr(C)]
    #[allow(dead_code)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct MouseHookInfo {
        pt: Point,
        mouse_data: u32,
        flags: u32,
        time: u32,
        extra_info: usize,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct KeyboardHookInfo {
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        time: u32,
        extra_info: usize,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct Msg {
        hwnd: *mut c_void,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt: Point,
        private: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn SetWindowsHookExW(id_hook: i32, proc_: usize, module: Hinstance, thread: u32) -> Hhook;
        fn CallNextHookEx(hook: Hhook, code: i32, w: usize, l: isize) -> isize;
        fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Hinstance;
        fn GetTickCount64() -> u64;
    }

    const WH_KEYBOARD_LL: i32 = 13;
    const WH_MOUSE_LL: i32 = 14;
    /// Событие создано программой (`SendInput`), а не человеком.
    const LLMHF_INJECTED: u32 = 0x0000_0001;
    const LLMHF_LOWER_IL_INJECTED: u32 = 0x0000_0002;
    const LLKHF_INJECTED: u32 = 0x0000_0010;
    const LLKHF_LOWER_IL_INJECTED: u32 = 0x0000_0002;

    pub fn now_ms() -> u64 {
        unsafe { GetTickCount64() }
    }

    unsafe extern "system" fn mouse_proc(code: i32, w: usize, l: isize) -> isize {
        if code >= 0 && l != 0 {
            let info = &*(l as *const MouseHookInfo);
            if info.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) == 0 {
                super::mark_local();
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, w, l)
    }

    unsafe extern "system" fn keyboard_proc(code: i32, w: usize, l: isize) -> isize {
        if code >= 0 && l != 0 {
            let info = &*(l as *const KeyboardHookInfo);
            if info.flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED) == 0 {
                super::mark_local();
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, w, l)
    }

    /// Поток хука: ставит оба хука и крутит очередь сообщений.
    pub fn hook_thread() {
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, mouse_proc as usize, instance, 0);
            let keys = SetWindowsHookExW(WH_KEYBOARD_LL, keyboard_proc as usize, instance, 0);
            if mouse.is_null() && keys.is_null() {
                return;
            }
            super::HOOK_READY.store(true, Ordering::SeqCst);
            let mut msg: Msg = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
