//! Определение активности владельца ПК.
//!
//! Используется `GetLastInputInfo`: системный счётчик тиков обновляется при
//! каждом событии ввода (мышь, клавиатура). Если он изменился с прошлой
//! проверки — значит владелец только что что-то сделал, и управление нужно
//! вернуть ему (с настраиваемой задержкой, по умолчанию 1 секунда).

#[cfg(windows)]
fn last_input_tick() -> Option<u32> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let ok = unsafe { GetLastInputInfo(&mut info).as_bool() };
    if ok {
        Some(info.dwTime)
    } else {
        None
    }
}

#[cfg(not(windows))]
fn last_input_tick() -> Option<u32> {
    None
}

/// Отслеживание активности локального владельца.
pub struct OwnerMonitor {
    prev_tick: Option<u32>,
}

impl OwnerMonitor {
    pub fn new() -> Self {
        Self {
            prev_tick: last_input_tick(),
        }
    }

    /// Вернуть true, если с момента прошлой проверки владелец сделал ввод.
    pub fn poll_local_input(&mut self) -> bool {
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
