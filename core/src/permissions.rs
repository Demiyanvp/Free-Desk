//! Профили прав (`PermissionProfile`).
//!
//! Правá описывают, что подключённому клиенту разрешено делать в сессии:
//! смотреть экран, управлять мышью и клавиатурой, читать и писать буфер обмена,
//! передавать файлы, слушать звук, печатать, отправлять служебные клавиши и
//! горячие клавиши.
//!
//! Готовые профили покрывают типовые сценарии, `Custom` позволяет собрать набор
//! из отдельных флагов. Профиль назначает сторона, принимающая подключение
//! (владелец ПК), и передаёт его клиенту сообщением `Permissions`.
//! Окончательную проверку делает агент: даже если клиент пришлёт запрещённое
//! действие, оно не будет выполнено.

/// Набор флагов прав.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PermissionSet {
    bits: u16,
}

impl PermissionSet {
    /// Трансляция экрана.
    pub const VIEW_SCREEN: u16 = 1 << 0;
    /// Мышь и клавиатура.
    pub const CONTROL_INPUT: u16 = 1 << 1;
    /// Чтение буфера обмена удалённого ПК.
    pub const CLIPBOARD_READ: u16 = 1 << 2;
    /// Запись в буфер обмена удалённого ПК.
    pub const CLIPBOARD_WRITE: u16 = 1 << 3;
    /// Передача файлов в обе стороны.
    pub const FILE_TRANSFER: u16 = 1 << 4;
    /// Звук с удалённого ПК.
    pub const AUDIO: u16 = 1 << 5;
    /// Печать на локальном принтере оператора.
    pub const PRINT: u16 = 1 << 6;
    /// Служебные клавиши (`Ctrl+Alt+Del`).
    pub const SPECIAL_KEYS: u16 = 1 << 7;
    /// Горячие клавиши (`Alt+Tab`, `Win`, `F1`–`F12`).
    pub const HOTKEYS: u16 = 1 << 8;
    /// Просмотр журнала событий.
    pub const VIEW_AUDIT: u16 = 1 << 9;

    /// Все известные флаги.
    pub const KNOWN: u16 = Self::VIEW_SCREEN
        | Self::CONTROL_INPUT
        | Self::CLIPBOARD_READ
        | Self::CLIPBOARD_WRITE
        | Self::FILE_TRANSFER
        | Self::AUDIO
        | Self::PRINT
        | Self::SPECIAL_KEYS
        | Self::HOTKEYS
        | Self::VIEW_AUDIT;

    /// Пустой набор: не разрешено ничего.
    pub const fn none() -> Self {
        Self { bits: 0 }
    }

    /// Все права.
    pub const fn all() -> Self {
        Self { bits: Self::KNOWN }
    }

    /// Набор из битовой маски; неизвестные биты отбрасываются.
    pub const fn from_bits(bits: u16) -> Self {
        Self {
            bits: bits & Self::KNOWN,
        }
    }

    /// Битовая маска набора.
    pub const fn bits(self) -> u16 {
        self.bits
    }

    /// Разрешено ли право.
    pub const fn has(self, flag: u16) -> bool {
        self.bits & flag != 0
    }

    /// Добавить право.
    pub const fn with(self, flag: u16) -> Self {
        Self {
            bits: self.bits | (flag & Self::KNOWN),
        }
    }

    /// Убрать право.
    pub const fn without(self, flag: u16) -> Self {
        Self {
            bits: self.bits & !flag,
        }
    }

    /// Пересечение наборов — при понижении прав.
    pub const fn intersect(self, other: Self) -> Self {
        Self {
            bits: self.bits & other.bits,
        }
    }

    /// Права, которых нет в другом наборе.
    pub const fn missing(self, other: Self) -> u16 {
        other.bits & !self.bits
    }

    /// Короткое описание для интерфейса.
    pub fn describe(self) -> String {
        const NAMES: [(u16, &str); 10] = [
            (PermissionSet::VIEW_SCREEN, "экран"),
            (PermissionSet::CONTROL_INPUT, "управление"),
            (PermissionSet::CLIPBOARD_READ, "чтение буфера"),
            (PermissionSet::CLIPBOARD_WRITE, "запись буфера"),
            (PermissionSet::FILE_TRANSFER, "файлы"),
            (PermissionSet::AUDIO, "звук"),
            (PermissionSet::PRINT, "печать"),
            (PermissionSet::SPECIAL_KEYS, "служебные клавиши"),
            (PermissionSet::HOTKEYS, "горячие клавиши"),
            (PermissionSet::VIEW_AUDIT, "журнал событий"),
        ];
        let mut parts: Vec<&str> = Vec::new();
        for (flag, name) in NAMES {
            if self.has(flag) {
                parts.push(name);
            }
        }
        if parts.is_empty() {
            "ничего".to_string()
        } else {
            parts.join(", ")
        }
    }
}

/// Готовые профили доступа.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ProfileKind {
    /// Только смотреть экран.
    ViewOnly,
    /// Просмотр и управление вводом.
    Control,
    /// Просмотр и передача файлов.
    FilesOnly,
    /// Просмотр и печать.
    PrintOnly,
    /// Всё разрешено.
    #[default]
    Full,
    /// Набор собран вручную.
    Custom,
}

impl ProfileKind {
    /// Все профили в порядке для выпадающего списка.
    pub const ALL: [Self; 6] = [
        Self::ViewOnly,
        Self::Control,
        Self::FilesOnly,
        Self::PrintOnly,
        Self::Full,
        Self::Custom,
    ];

    /// Код профиля в протоколе.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::ViewOnly => 0,
            Self::Control => 1,
            Self::FilesOnly => 2,
            Self::PrintOnly => 3,
            Self::Full => 4,
            Self::Custom => 5,
        }
    }

    /// Профиль по коду из протокола; неизвестный код — `Full`.
    pub const fn from_u8(code: u8) -> Self {
        match code {
            0 => Self::ViewOnly,
            1 => Self::Control,
            2 => Self::FilesOnly,
            3 => Self::PrintOnly,
            5 => Self::Custom,
            _ => Self::Full,
        }
    }

    /// Название для интерфейса.
    pub const fn title(self) -> &'static str {
        match self {
            Self::ViewOnly => "Только просмотр",
            Self::Control => "Управление",
            Self::FilesOnly => "Только файлы",
            Self::PrintOnly => "Только печать",
            Self::Full => "Полный доступ",
            Self::Custom => "Свой набор",
        }
    }

    /// Права, которые даёт профиль.
    pub const fn permissions(self) -> PermissionSet {
        match self {
            Self::ViewOnly => PermissionSet::from_bits(PermissionSet::VIEW_SCREEN),
            Self::Control => PermissionSet::from_bits(
                PermissionSet::VIEW_SCREEN
                    | PermissionSet::CONTROL_INPUT
                    | PermissionSet::SPECIAL_KEYS
                    | PermissionSet::HOTKEYS
                    | PermissionSet::CLIPBOARD_READ
                    | PermissionSet::CLIPBOARD_WRITE,
            ),
            Self::FilesOnly => {
                PermissionSet::from_bits(PermissionSet::VIEW_SCREEN | PermissionSet::FILE_TRANSFER)
            }
            Self::PrintOnly => {
                PermissionSet::from_bits(PermissionSet::VIEW_SCREEN | PermissionSet::PRINT)
            }
            Self::Full | Self::Custom => PermissionSet::all(),
        }
    }
}

/// Профиль прав вместе с конкретным набором флагов.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PermissionProfile {
    /// Выбранный профиль.
    pub kind: ProfileKind,
    /// Права; для готового профиля всегда равны `kind.permissions()`.
    pub permissions: PermissionSet,
}

impl PermissionProfile {
    /// Профиль из готового набора.
    pub const fn new(kind: ProfileKind) -> Self {
        Self {
            kind,
            permissions: kind.permissions(),
        }
    }

    /// Свой набор флагов.
    pub const fn custom(permissions: PermissionSet) -> Self {
        Self {
            kind: ProfileKind::Custom,
            permissions,
        }
    }

    /// Полный доступ.
    pub const fn full() -> Self {
        Self::new(ProfileKind::Full)
    }

    /// Только просмотр.
    pub const fn view_only() -> Self {
        Self::new(ProfileKind::ViewOnly)
    }

    /// Разрешено ли право.
    pub const fn allows(&self, flag: u16) -> bool {
        self.permissions.has(flag)
    }

    /// Понизить права до пересечения с другим набором (условный доступ).
    pub fn restrict(&mut self, limit: PermissionSet) {
        let narrowed = self.permissions.intersect(limit);
        if narrowed != self.permissions {
            self.permissions = narrowed;
            if self.kind != ProfileKind::Custom || narrowed != self.kind.permissions() {
                self.kind = ProfileKind::Custom;
            }
        }
    }

    /// Подпись для интерфейса: название профиля и перечень прав.
    pub fn label(&self) -> String {
        if self.kind == ProfileKind::Custom {
            format!("{}: {}", self.kind.title(), self.permissions.describe())
        } else {
            self.kind.title().to_string()
        }
    }

    /// Кодирование в протокол: байт профиля и маска прав.
    pub fn encode(&self) -> [u8; 3] {
        let bits = self.permissions.bits().to_le_bytes();
        [self.kind.to_u8(), bits[0], bits[1]]
    }

    /// Декодирование из протокола.
    pub fn decode(data: [u8; 3]) -> Self {
        let kind = ProfileKind::from_u8(data[0]);
        let permissions = PermissionSet::from_bits(u16::from_le_bytes([data[1], data[2]]));
        Self { kind, permissions }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_only_has_only_screen() {
        let profile = PermissionProfile::view_only();
        assert!(profile.allows(PermissionSet::VIEW_SCREEN));
        assert!(!profile.allows(PermissionSet::CONTROL_INPUT));
        assert!(!profile.allows(PermissionSet::PRINT));
        assert!(!profile.allows(PermissionSet::HOTKEYS));
    }

    #[test]
    fn full_allows_everything() {
        let profile = PermissionProfile::full();
        for flag in [
            PermissionSet::VIEW_SCREEN,
            PermissionSet::CONTROL_INPUT,
            PermissionSet::CLIPBOARD_READ,
            PermissionSet::CLIPBOARD_WRITE,
            PermissionSet::FILE_TRANSFER,
            PermissionSet::AUDIO,
            PermissionSet::PRINT,
            PermissionSet::SPECIAL_KEYS,
            PermissionSet::HOTKEYS,
            PermissionSet::VIEW_AUDIT,
        ] {
            assert!(profile.allows(flag));
        }
    }

    #[test]
    fn roundtrip_every_preset() {
        for kind in ProfileKind::ALL {
            let profile = PermissionProfile::new(kind);
            let decoded = PermissionProfile::decode(profile.encode());
            assert_eq!(decoded.kind, kind);
            assert_eq!(decoded.permissions.bits(), profile.permissions.bits());
        }
    }

    #[test]
    fn unknown_bits_are_dropped() {
        let profile = PermissionProfile::decode([4, 0xff, 0xff]);
        assert_eq!(profile.permissions.bits(), PermissionSet::KNOWN);
        assert_eq!(profile.kind, ProfileKind::Full);
    }

    #[test]
    fn restrict_narrows_to_limit() {
        let mut profile = PermissionProfile::full();
        profile.restrict(PermissionSet::from_bits(
            PermissionSet::VIEW_SCREEN | PermissionSet::FILE_TRANSFER,
        ));
        assert!(profile.allows(PermissionSet::VIEW_SCREEN));
        assert!(profile.allows(PermissionSet::FILE_TRANSFER));
        assert!(!profile.allows(PermissionSet::CONTROL_INPUT));
        assert_eq!(profile.kind, ProfileKind::Custom);
    }

    #[test]
    fn restrict_keeps_kind_when_unchanged() {
        let mut profile = PermissionProfile::view_only();
        profile.restrict(PermissionSet::all());
        assert_eq!(profile.kind, ProfileKind::ViewOnly);
    }
}
