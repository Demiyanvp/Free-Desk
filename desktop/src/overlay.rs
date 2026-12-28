//! Виртуальная мышь клиента на экране ПК.
//!
//! Когда удалённая сторона не управляет компьютером (режим «просмотр» на телефоне,
//! ввод заблокирован владельцем, управление перехвачено), поверх рабочего стола
//! показывается небольшая стрелка в том месте, куда указывает клиент.
//!
//! Окно рисуется на Win32 напрямую (user32/gdi32) — без лишних зависимостей:
//! прозрачное по цветовому ключу, не забирает фокус и не мешает нажимать мышью
//! (`WS_EX_TRANSPARENT`). На других платформах модуль ничего не делает.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Общее состояние оверлея между сессией и потоком отрисовки.
#[derive(Default)]
pub struct OverlayState {
    position: Mutex<Option<(i32, i32)>>,
    visible: AtomicBool,
}

impl OverlayState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Куда указывает клиент (координаты экрана ПК).
    pub fn set_position(&self, x: i32, y: i32) {
        if let Ok(mut p) = self.position.lock() {
            *p = Some((x, y));
        }
    }

    /// Показывать ли виртуальную мышь.
    pub fn set_visible(&self, visible: bool) {
        self.visible.store(visible, Ordering::SeqCst);
    }

    /// Сессия завершилась — убираем стрелку.
    pub fn clear(&self) {
        if let Ok(mut p) = self.position.lock() {
            *p = None;
        }
        self.visible.store(false, Ordering::SeqCst);
    }

    fn snapshot(&self) -> (Option<(i32, i32)>, bool) {
        let pos = self.position.lock().ok().and_then(|p| *p);
        (pos, self.visible.load(Ordering::SeqCst))
    }
}

/// Запустить поток с окном оверлея (один раз за работу программы).
pub fn spawn(state: Arc<OverlayState>) {
    #[cfg(windows)]
    {
        let _ = std::thread::Builder::new()
            .name("freodesk-overlay".to_string())
            .spawn(move || platform::run(state));
    }
    #[cfg(not(windows))]
    {
        let _ = state;
    }
}

#[cfg(windows)]
mod platform {
    use super::OverlayState;
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::time::Duration;

    type Hwnd = *mut c_void;
    type Hinstance = *mut c_void;
    type Hbrush = *mut c_void;
    type Hpen = *mut c_void;
    type Hdc = *mut c_void;

    #[repr(C)]
    #[allow(dead_code)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct WndClassW {
        style: u32,
        lpfn_wnd_proc: Option<unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: Hinstance,
        h_icon: *mut c_void,
        h_cursor: *mut c_void,
        hbr_background: Hbrush,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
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

    #[repr(C)]
    #[allow(dead_code)]
    struct PaintStruct {
        hdc: Hdc,
        f_erase: i32,
        rc_paint: Rect,
        f_restore: i32,
        f_inc_update: i32,
        rgb_reserved: [u8; 32],
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassW(class: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Hwnd,
            menu: *mut c_void,
            instance: Hinstance,
            param: *mut c_void,
        ) -> Hwnd;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn SetLayeredWindowAttributes(hwnd: Hwnd, key: u32, alpha: u8, flags: u32) -> i32;
        fn SetWindowPos(
            hwnd: Hwnd,
            after: Hwnd,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn InvalidateRect(hwnd: Hwnd, rect: *const Rect, erase: i32) -> i32;
        fn PeekMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32, remove: u32) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn BeginPaint(hwnd: Hwnd, ps: *mut PaintStruct) -> Hdc;
        fn EndPaint(hwnd: Hwnd, ps: *const PaintStruct) -> i32;
        fn FillRect(hdc: Hdc, rect: *const Rect, brush: Hbrush) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Hinstance;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateSolidBrush(color: u32) -> Hbrush;
        fn CreatePen(style: i32, width: i32, color: u32) -> Hpen;
        fn SelectObject(hdc: Hdc, obj: *mut c_void) -> *mut c_void;
        fn DeleteObject(obj: *mut c_void) -> i32;
        fn Polygon(hdc: Hdc, points: *const Point, count: i32) -> i32;
    }

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

    const LWA_COLORKEY: u32 = 0x1;
    /// Общая прозрачность окна: стрелка видна, но не мешает.
    const LWA_ALPHA: u32 = 0x2;
    const CURSOR_ALPHA: u8 = 150;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const SW_HIDE: i32 = 0;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_NOZORDER: u32 = 0x0004;
    const PM_REMOVE: u32 = 0x0001;
    const WM_PAINT: u32 = 0x000F;
    const WM_ERASEBKGND: u32 = 0x0014;
    const PS_SOLID: i32 = 0;

    /// Цвет-ключ прозрачности: всё, что им закрашено, не видно.
    const KEY_COLOR: u32 = 0x0003_0201;
    const CURSOR_W: i32 = 34;
    const CURSOR_H: i32 = 38;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Контур стрелки относительно левого верхнего угла окна.
    fn arrow_points() -> [Point; 7] {
        [
            Point { x: 2, y: 2 },
            Point { x: 2, y: 30 },
            Point { x: 9, y: 23 },
            Point { x: 14, y: 35 },
            Point { x: 19, y: 33 },
            Point { x: 14, y: 21 },
            Point { x: 24, y: 21 },
        ]
    }

    unsafe extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
        match msg {
            WM_PAINT => {
                let mut ps: PaintStruct = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let rect = Rect {
                    left: 0,
                    top: 0,
                    right: CURSOR_W,
                    bottom: CURSOR_H,
                };
                let key_brush = CreateSolidBrush(KEY_COLOR);
                FillRect(hdc, &rect, key_brush);
                DeleteObject(key_brush);

                let outline = CreatePen(PS_SOLID, 2, 0x00FF_FFFF);
                let fill = CreateSolidBrush(0x0020_1410);
                let old_pen = SelectObject(hdc, outline);
                let old_brush = SelectObject(hdc, fill);
                let points = arrow_points();
                Polygon(hdc, points.as_ptr(), points.len() as i32);
                SelectObject(hdc, old_pen);
                SelectObject(hdc, old_brush);
                DeleteObject(outline);
                DeleteObject(fill);

                EndPaint(hwnd, &ps);
                0
            }
            WM_ERASEBKGND => 1,
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }

    unsafe fn create_window() -> Option<Hwnd> {
        let class_name = wide("FreeDeskVirtualCursor");
        let instance = GetModuleHandleW(std::ptr::null());
        let class = WndClassW {
            style: 0x0001 | 0x0002,
            lpfn_wnd_proc: Some(wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: instance,
            h_icon: std::ptr::null_mut(),
            h_cursor: std::ptr::null_mut(),
            hbr_background: std::ptr::null_mut(),
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: class_name.as_ptr(),
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            wide("Free-Desk: указатель клиента").as_ptr(),
            WS_POPUP,
            0,
            0,
            CURSOR_W,
            CURSOR_H,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            return None;
        }
        // Цветовой ключ убирает фон, LWA_ALPHA делает саму стрелку полупрозрачной.
        SetLayeredWindowAttributes(hwnd, KEY_COLOR, CURSOR_ALPHA, LWA_COLORKEY | LWA_ALPHA);
        Some(hwnd)
    }

    pub fn run(state: Arc<OverlayState>) {
        unsafe {
            let hwnd = match create_window() {
                Some(h) => h,
                None => return,
            };
            let mut shown = false;
            let mut last_pos: Option<(i32, i32)> = None;
            loop {
                let mut msg: Msg = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&msg);
                }
                let (pos, visible) = state.snapshot();
                let pos = match (pos, visible) {
                    (Some(p), true) => Some(p),
                    _ => None,
                };
                match pos {
                    Some((x, y)) => {
                        if !shown {
                            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                            shown = true;
                        }
                        if last_pos != Some((x, y)) {
                            SetWindowPos(
                                hwnd,
                                std::ptr::null_mut(),
                                x,
                                y,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                            );
                            InvalidateRect(hwnd, std::ptr::null(), 0);
                            last_pos = Some((x, y));
                        }
                    }
                    None => {
                        if shown {
                            ShowWindow(hwnd, SW_HIDE);
                            shown = false;
                            last_pos = None;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}
