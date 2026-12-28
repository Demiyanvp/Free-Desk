//! Перехват локальных горячих клавиш на стороне оператора.
//!
//! Когда перехват включён и окно Free-Desk активно, клавиатура не отдаётся системе:
//! клавиши уходят на удалённый компьютер **физическими скан-кодами**, поэтому
//! `Alt+Tab`, `Win+L`, `Win+D`, `Ctrl+Shift+Esc` и подобные сочетания работают там,
//! а не здесь. `Ctrl+Alt+Del` Windows не даёт эмулировать клавишами, поэтому он
//! отправляется отдельной командой протокола.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// Что произошло с клавиатурой.
pub enum HookEvent {
    /// Обычная клавиша: скан-код, расширенная ли, нажатие.
    Scan {
        scan: u16,
        extended: bool,
        down: bool,
    },
    /// Служебная комбинация (1 — Ctrl+Alt+Del).
    Special(u8),
}

type Sink = Box<dyn Fn(HookEvent) + Send + Sync>;

struct State {
    enabled: AtomicBool,
    ctrl: AtomicBool,
    alt: AtomicBool,
    sink: Sink,
}

/// Состояние хука — одно на программу.
static STATE: OnceLock<State> = OnceLock::new();

fn state() -> Option<&'static State> {
    STATE.get()
}

/// Включить или выключить перехват.
pub fn set_enabled(on: bool) {
    if let Some(s) = state() {
        s.enabled.store(on, Ordering::SeqCst);
    }
}

pub fn is_enabled() -> bool {
    state()
        .map(|s| s.enabled.load(Ordering::SeqCst))
        .unwrap_or(false)
}

/// Запустить хук клавиатуры (вызывается один раз за работу программы).
pub fn start(sink: Sink) {
    if STATE
        .set(State {
            enabled: AtomicBool::new(false),
            ctrl: AtomicBool::new(false),
            alt: AtomicBool::new(false),
            sink,
        })
        .is_err()
    {
        return; // уже запущено
    }
    #[cfg(windows)]
    {
        let _ = std::thread::Builder::new()
            .name("freodesk-hotkeys".to_string())
            .spawn(|| platform::hook_thread());
    }
}

#[cfg(windows)]
mod platform {
    use super::{state, HookEvent};
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;

    type Hinstance = *mut c_void;
    type Hhook = *mut c_void;
    type Hwnd = *mut c_void;

    #[repr(C)]
    #[allow(dead_code)]
    struct Point {
        x: i32,
        y: i32,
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
        hwnd: Hwnd,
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
        fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn GetForegroundWindow() -> Hwnd;
        fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Hinstance;
        fn GetCurrentProcessId() -> u32;
    }

    const WH_KEYBOARD_LL: i32 = 13;
    const LLKHF_EXTENDED: u32 = 0x01;
    const LLKHF_INJECTED: u32 = 0x10;
    const LLKHF_UP: u32 = 0x80;
    const VK_DELETE: u32 = 0x2E;

    /// Окно в фокусе принадлежит нашей программе.
    fn foreground_is_ours() -> bool {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return false;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            pid == GetCurrentProcessId()
        }
    }

    fn is_ctrl(vk: u32) -> bool {
        matches!(vk, 0x11 | 0xA2 | 0xA3)
    }

    fn is_alt(vk: u32) -> bool {
        matches!(vk, 0x12 | 0xA4 | 0xA5)
    }

    unsafe extern "system" fn keyboard_proc(code: i32, w: usize, l: isize) -> isize {
        if code >= 0 && l != 0 {
            let info = &*(l as *const KeyboardHookInfo);
            let state = match state() {
                Some(s) => s,
                None => return CallNextHookEx(std::ptr::null_mut(), code, w, l),
            };
            let injected = info.flags & LLKHF_INJECTED != 0;
            if !injected && state.enabled.load(Ordering::SeqCst) && foreground_is_ours() {
                let down = info.flags & LLKHF_UP == 0;
                let extended = info.flags & LLKHF_EXTENDED != 0;
                let scan = info.scan_code as u16;
                if is_ctrl(info.vk_code) {
                    state.ctrl.store(down, Ordering::SeqCst);
                }
                if is_alt(info.vk_code) {
                    state.alt.store(down, Ordering::SeqCst);
                }
                if info.vk_code == VK_DELETE
                    && down
                    && state.ctrl.load(Ordering::SeqCst)
                    && state.alt.load(Ordering::SeqCst)
                {
                    // Ctrl+Alt+Del клавишами не эмулируется — уходит отдельной командой.
                    (state.sink)(HookEvent::Special(1));
                } else {
                    (state.sink)(HookEvent::Scan {
                        scan,
                        extended,
                        down,
                    });
                }
                // Клавишу не отдаём системе: она уже ушла на удалённый компьютер.
                return 1;
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, w, l)
    }

    pub fn hook_thread() {
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, keyboard_proc as usize, instance, 0);
            if hook.is_null() {
                return;
            }
            let mut msg: Msg = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
