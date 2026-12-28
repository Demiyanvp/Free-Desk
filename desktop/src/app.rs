//! Интерфейс Free-Desk (полностью на русском языке).

use crate::audit;
use crate::client::{self, Target};
use crate::devices;
use freodesk_core::devices::{MismatchAction, TrustState};
use crate::config::{self, Config};
use crate::ctx::{ApprovalRequestUi, Ctx, FrameData, UiEvent};
use crate::files;
use crate::history;
use crate::hotkeys;
use crate::printing;
use crate::host;
use freodesk_core::id;
use freodesk_core::protocol::Message;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Main,
    Connect,
    Settings,
}

pub struct App {
    ctx: Arc<Ctx>,
    rt: Arc<tokio::runtime::Runtime>,
    tab: Tab,
    logs: Vec<String>,
    status: String,
    error: Option<String>,
    approval: Option<ApprovalRequestUi>,
    pending_frame: Option<FrameData>,
    texture: Option<egui::TextureHandle>,
    tex_size: (u16, u16),
    frames_in_second: u32,
    fps_mark: Instant,
    remote_fps: f32,
    connect_target: String,
    connect_pin: String,
    /// Разрешить управление (мышь и клавиатура) при подключении.
    connect_control: bool,
    /// Путь к файлу, который отправляем удалённой стороне.
    file_path: String,
    /// Принимать звук с удалённого компьютера.
    connect_audio: bool,
    settings: Config,
    local_ip: String,
    primary_down: bool,
    secondary_down: bool,
    last_modifiers: egui::Modifiers,
    show_viewer: bool,
    warning_collapsed: bool,
    cursor_pos: (u16, u16),
    cursor_shape: u8,
    /// История подключений к этому компьютеру (см. `freodesk-history.json`).
    history: Vec<history::Entry>,
    /// Когда история читалась с диска в последний раз.
    history_at: Instant,
    /// Поле «добавить доверенное устройство по ID».
    trust_input: String,
    /// Галочка «доверять этому устройству» в запросе на подключение.
    approval_trust: bool,
    /// Документы, полученные для печати на принтере оператора.
    prints: Vec<PrintItem>,
    /// Принтеры этого компьютера (для выбора при печати).
    printers: Vec<String>,
    /// Список принтеров уже прочитан в этой сессии.
    printers_loaded: bool,
    /// Черновик политики условного доступа (сохраняется по кнопке).
    policy: freodesk_core::devices::AccessPolicy,

}

/// Документ, ожидающий печати на локальном принтере.
pub struct PrintItem {
    id: u32,
    name: String,
    path: String,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        ctx: Arc<Ctx>,
        rt: Arc<tokio::runtime::Runtime>,
    ) -> Self {
        setup_fonts(&cc.egui_ctx);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let mut style = (*cc.egui_ctx.style()).clone();
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        cc.egui_ctx.set_style(style);

        let cfg = ctx.snapshot();
        let connect_target = cfg.last_target.clone();
        let settings = cfg.clone();
        let mut app = Self {
            ctx: ctx.clone(),
            rt,
            tab: Tab::Main,
            logs: Vec::new(),
            status: String::new(),
            error: None,
            approval: None,
            pending_frame: None,
            texture: None,
            tex_size: (0, 0),
            frames_in_second: 0,
            fps_mark: Instant::now(),
            remote_fps: 0.0,
            connect_target,
            connect_pin: String::new(),
            connect_control: true,
            file_path: String::new(),
            connect_audio: true,
            settings,
            local_ip: local_ip().unwrap_or_else(|| "—".to_string()),
            primary_down: false,
            secondary_down: false,
            last_modifiers: egui::Modifiers::NONE,
            show_viewer: true,
            warning_collapsed: cfg.warning_ack,
            cursor_pos: (0, 0),
            cursor_shape: 0,
            history: history::load(),
            history_at: Instant::now(),
            trust_input: String::new(),
            approval_trust: false,
            prints: Vec::new(),
            printers: Vec::new(),
            printers_loaded: false,
            policy: devices::policy(),

        };
        // Перехват горячих клавиш: клавиши уходят на удалённый ПК скан-кодами.
        {
            let ctx_hot = app.ctx.clone();
            hotkeys::start(Box::new(move |event: hotkeys::HookEvent| match event {
                hotkeys::HookEvent::Scan {
                    scan,
                    extended,
                    down,
                } => {
                    ctx_hot.send_input(Message::ScanKey {
                        scan_code: scan,
                        flags: if extended {
                            freodesk_core::protocol::scan_flags::EXTENDED
                        } else {
                            0
                        },
                        down,
                    });
                }
                hotkeys::HookEvent::Special(kind) => {
                    // Отпускаем модификаторы на удалённой стороне и шлём служебную команду.
                    ctx_hot.send_input(Message::ScanKey {
                        scan_code: 0x1D,
                        flags: 0,
                        down: false,
                    });
                    ctx_hot.send_input(Message::ScanKey {
                        scan_code: 0x38,
                        flags: 0,
                        down: false,
                    });
                    ctx_hot.send_input(Message::SpecialKey { kind });
                }
            }));
            hotkeys::set_enabled(app.settings.intercept_hotkeys && app.session_active());
        }

        app.push_log(format!(
            "Ваш ID: {}. Настройки хранятся в файле freodesk.json рядом с программой.",
            id::format_id(cfg.id)
        ));

        // Автоматически начинаем принимать подключения.
        host::start(&app.rt, app.ctx.clone());
        app.push_log("Приём подключений включён автоматически.");
        app
    }

    fn push_log(&mut self, text: impl Into<String>) {
        let t = text.into();
        let stamp = chrono_like_now();
        self.logs.push(format!("[{stamp}] {t}"));
        if self.logs.len() > 300 {
            self.logs.remove(0);
        }
    }

    fn drain_events(&mut self, egui_ctx: &egui::Context) {
        let events: Vec<UiEvent> = {
            let ctx = self.ctx.clone();
            let mut rx = ctx.take_rx();
            let mut out = Vec::new();
            while let Ok(ev) = rx.try_recv() {
                out.push(ev);
            }
            out
        };
        for ev in events {
            match ev {
                UiEvent::Log(text) => self.push_log(text),
                UiEvent::Error(text) => {
                    self.push_log(format!("Ошибка: {text}"));
                    self.error = Some(text);
                }
                UiEvent::Status(text) => self.status = text,
                UiEvent::PrintReady { id, name, path } => {
                    self.push_log(format!("Документ готов к печати: {name}"));
                    if !self.prints.iter().any(|item| item.id == id) {
                        self.prints.push(PrintItem { id, name, path });
                    }
                }
                UiEvent::Approval(req) => {
                    self.approval = Some(req);
                }
                UiEvent::Frame(frame) => {
                    self.frames_in_second += 1;
                    self.pending_frame = Some(frame);
                    egui_ctx.request_repaint();
                }
                UiEvent::SessionStarted {
                    peer_name,
                    peer_id,
                    via,
                } => {
                    self.push_log(format!(
                        "Сессия начата: {peer_name} (ID {}), {via}",
                        id::format_id(peer_id)
                    ));
                    self.status = format!("Подключено: {peer_name}");
                    self.show_viewer = true;
                    // Список принтеров читается при первом показе блока «Печать».
                    self.printers_loaded = false;
                }
                UiEvent::SessionEnded { reason } => {
                    self.push_log(format!("Сессия завершена: {reason}"));
                    self.status.clear();
                    self.texture = None;
                    self.pending_frame = None;
                    self.primary_down = false;
                    self.secondary_down = false;
                    self.prints.clear();
                }
                UiEvent::Control {
                    remote_active,
                    input_allowed,
                } => {
                    let _ = remote_active;
                    let _ = input_allowed;
                }
            }
        }
    }

    fn session_active(&self) -> bool {
        self.ctx.session_active.load(Ordering::SeqCst)
    }

    // ------------------------------------------------------------------
    // Верхняя панель
    // ------------------------------------------------------------------
    fn draw_header(&mut self, ctx: &egui::Context) {
        let id_text = id::format_id(self.ctx.snapshot().id);
        egui::TopBottomPanel::top("header")
            .frame(egui::Frame::none().fill(egui::Color32::from_rgb(24, 26, 31)).inner_margin(12.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(egui::RichText::new("Free-Desk").strong().size(22.0));
                    ui.label(
                        egui::RichText::new("удалённый рабочий стол")
                            .weak()
                            .size(13.0),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let running = self.ctx.host_running.load(Ordering::SeqCst);
                        let (dot, label) = if running {
                            (egui::Color32::from_rgb(80, 200, 120), "Готов к подключениям")
                        } else {
                            (egui::Color32::from_rgb(200, 120, 80), "Приём выключен")
                        };
                        ui.label(egui::RichText::new(label).color(dot));
                        ui.label("●");
                        ui.separator();
                        ui.label(egui::RichText::new(format!("ID: {id_text}")).strong().size(16.0));
                    });
                });
            });
    }

    // ------------------------------------------------------------------
    // Предупреждение безопасности
    // ------------------------------------------------------------------
    fn draw_warning(&mut self, ui: &mut egui::Ui) {
        if self.warning_collapsed {
            return;
        }
        let frame = egui::Frame::none()
            .fill(egui::Color32::from_rgb(80, 62, 12))
            .rounding(egui::Rounding::same(8.0))
            .inner_margin(egui::Margin::symmetric(12.0, 10.0));
        frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("⚠").size(20.0).color(egui::Color32::from_rgb(255, 200, 70)));
                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new(
                            "Передавайте свой ID и принимайте подключения только от людей, \
                             которым вы полностью доверяете",
                        )
                        .strong()
                        .color(egui::Color32::from_rgb(255, 226, 150)),
                    );
                    ui.label(
                        egui::RichText::new(
                            "Любой, кто подключится, увидит ваш экран и сможет управлять \
                             мышью и клавиатурой, пока вы не отключите его.",
                        )
                        .small()
                        .color(egui::Color32::from_rgb(220, 205, 160)),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if ui.button("Понятно").clicked() {
                        self.warning_collapsed = true;
                        if let Ok(mut g) = self.ctx.cfg.lock() {
                            g.warning_ack = true;
                        }
                        self.ctx.save();
                        self.push_log(
                            "Предупреждение скрыто. Вернуть его можно в разделе «Настройки»."
                                .to_string(),
                        );
                    }
                });
            });
        });
        ui.add_space(6.0);
    }

    // ------------------------------------------------------------------
    // Вкладка «Главная»
    // ------------------------------------------------------------------
    fn draw_main(&mut self, ui: &mut egui::Ui) {
        self.draw_warning(ui);
        let cfg = self.ctx.snapshot();
        let id_text = id::format_id(cfg.id);

        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new("Ваш адрес (ID)").weak());
                    ui.label(egui::RichText::new(id_text.clone()).size(32.0).strong());
                });
                ui.add_space(16.0);
                ui.vertical(|ui| {
                    if ui.button("Копировать ID").clicked() {
                        let digits = id_text.replace(' ', "");
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(digits.clone());
                        }
                        ui.output_mut(|o| o.copied_text = digits.clone());
                        self.push_log("ID скопирован в буфер обмена");
                    }
                    if ui.button("Скопировать адрес для локальной сети").clicked() {
                        let addr = format!("{}:{}", self.local_ip, cfg.lan_port);
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(addr.clone());
                        }
                        ui.output_mut(|o| o.copied_text = addr.clone());
                        self.push_log(format!("Адрес скопирован: {addr}"));
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Адрес в локальной сети:").weak());
                ui.monospace(format!("{}:{}", self.local_ip, cfg.lan_port));
                ui.label(
                    egui::RichText::new("(подключение по IP работает без сервера)")
                        .small()
                        .weak(),
                );
            });
            if cfg.server_configured() {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Сервер:").weak());
                    ui.monospace(cfg.signal_addr());
                });
            } else {
                ui.label(
                    egui::RichText::new(
                        "Сервер не задан — подключения по ID через интернет недоступны. \
                         Укажите свой сервер в разделе «Настройки».",
                    )
                    .small()
                    .color(egui::Color32::from_rgb(230, 180, 90)),
                );
            }
        });

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Доступ к этому компьютеру").strong());
            let mut mode = self.settings.auth_mode.clone();
            let mut pin = self.settings.pin.clone();
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.radio_value(&mut mode, "approval".to_string(), "Подтверждать в один клик");
                ui.radio_value(&mut mode, "pin".to_string(), "Запрашивать PIN-код");
            });
            if mode == "pin" {
                ui.horizontal(|ui| {
                    ui.label("PIN-код (минимум 4 символа):");
                    let resp = ui.add(egui::TextEdit::singleline(&mut pin).desired_width(120.0).password(false));
                    if resp.changed() {
                        changed = true;
                    }
                    if ui.button("Случайный").clicked() {
                        pin = gen_pin();
                        changed = true;
                    }
                });
            }
            if mode != self.settings.auth_mode {
                changed = true;
            }
            if changed {
                self.settings.auth_mode = mode;
                self.settings.pin = pin;
                if let Ok(mut g) = self.ctx.cfg.lock() {
                    g.auth_mode = self.settings.auth_mode.clone();
                    g.pin = self.settings.pin.clone();
                }
                self.ctx.save();
            }

            ui.horizontal(|ui| {
                let running = self.ctx.host_running.load(Ordering::SeqCst);
                if running {
                    if ui
                        .add(egui::Button::new(
                            egui::RichText::new("Остановить приём подключений")
                                .color(egui::Color32::from_rgb(255, 170, 160)),
                        ))
                        .clicked()
                    {
                        host::stop(&self.ctx);
                        self.push_log("Приём подключений остановлен");
                    }
                } else if ui.button("Начать приём подключений").clicked() {
                    self.restart_host();
                }
                ui.label(
                    egui::RichText::new("Входящий запрос появится отдельным окном.")
                        .small()
                        .weak(),
                );
            });
        });

        ui.add_space(8.0);
        if self.approval.is_some() {
            let (name, cid) = match self.approval.as_ref() {
                Some(a) => (a.client_name.clone(), a.client_id),
                None => (String::new(), 0),
            };
            let mut respond: Option<bool> = None;
            let mut trust = self.approval_trust;
            egui::Frame::none()
                .fill(egui::Color32::from_rgb(40, 60, 45))
                .rounding(egui::Rounding::same(8.0))
                .inner_margin(egui::Margin::same(12.0))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("⚠ Запрос на подключение")
                            .strong()
                            .size(16.0),
                    );
                    ui.label(format!(
                        "«{name}» (ID {}) хочет подключиться к этому компьютеру и увидеть ваш экран.",
                        id::format_id(cid)
                    ));
                    ui.checkbox(
                        &mut trust,
                        "Доверять этому устройству — больше не спрашивать",
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::Button::new(
                                egui::RichText::new("Принять").strong(),
                            ))
                            .clicked()
                        {
                            respond = Some(true);
                        }
                        if ui.button("Отклонить").clicked() {
                            respond = Some(false);
                        }
                    });
                });
            self.approval_trust = trust;
            if let Some(answer) = respond {
                if let Some(req) = self.approval.take() {
                    let _ = req.respond.send(answer);
                }
                if answer && trust {
                    self.trust_device(cid, &name);
                }
                self.approval_trust = false;
            }
        }

        self.draw_history(ui);
    }

    /// История подключений к этому компьютеру: кто подключался и с какого устройства.
    fn draw_history(&mut self, ui: &mut egui::Ui) {
        if self.history_at.elapsed() > std::time::Duration::from_secs(2) {
            self.history = history::load();
            self.history_at = Instant::now();
        }
        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Последние подключения").strong());
                if ui.button("Обновить").clicked() {
                    self.history = history::load();
                    self.history_at = Instant::now();
                }
                if ui.button("Очистить историю").clicked() {
                    history::clear();
                    self.history.clear();
                    self.push_log("История подключений очищена");
                }
            });
            ui.label(
                egui::RichText::new(
                    "История хранится в файле freodesk-history.json рядом с программой \
                     и не пропадает после перезапуска.",
                )
                .small()
                .weak(),
            );
            if self.history.is_empty() {
                ui.label(
                    egui::RichText::new("Пока никто не подключался.").small().weak(),
                );
                return;
            }
            // Схлопываем по устройству: одна строка на устройство, с числом подключений.
            let entries: Vec<history::Entry> = {
                let mut rows: Vec<history::Entry> = Vec::new();
                for entry in self.history.iter() {
                    match rows.iter_mut().find(|row| row.id == entry.id && row.id >= 100_000_000)
                    {
                        Some(row) => {
                            // Время и адрес — самые свежие (история отсортирована по времени).
                            row.time_ms = entry.time_ms;
                            row.addr = entry.addr.clone();
                            row.via = entry.via.clone();
                            row.result = entry.result.clone();
                            row.trusted = entry.trusted;
                            row.count = row.count.saturating_add(entry.count.max(1));
                        }
                        None => rows.push(entry.clone()),
                    }
                }
                rows.into_iter().take(8).collect()
            };
            let trusted_list = self.ctx.snapshot().trusted;
            let mut to_trust: Option<(u32, String)> = None;
            let mut to_untrust: Option<u32> = None;
            for entry in &entries {
                ui.horizontal(|ui| {
                    ui.monospace(history::fmt_time(entry.time_ms));
                    ui.label(egui::RichText::new(entry.label()).strong());
                    if !entry.addr.is_empty() {
                        ui.label(egui::RichText::new(format!("· {}", entry.addr)).small().weak());
                    }
                    if !entry.via.is_empty() {
                        ui.label(egui::RichText::new(format!("· {}", entry.via)).small().weak());
                    }
                    if entry.count > 1 {
                        ui.label(
                            egui::RichText::new(format!("×{}", entry.count))
                                .small()
                                .weak(),
                        );
                    }
                    if !entry.result.is_empty() {
                        let color = if entry.result.starts_with("подключено") {
                            egui::Color32::from_rgb(120, 200, 140)
                        } else {
                            egui::Color32::from_rgb(230, 160, 120)
                        };
                        ui.label(egui::RichText::new(&entry.result).small().color(color));
                    }
                    let known = trusted_list.iter().any(|d| d.id == entry.id);
                    if entry.id >= 100_000_000 {
                        if known {
                            if ui.small_button("Убрать доверие").clicked() {
                                to_untrust = Some(entry.id);
                            }
                        } else if ui.small_button("Доверять").clicked() {
                            to_trust = Some((entry.id, entry.name.clone()));
                        }
                    }
                });
            }
            if let Some((tid, tname)) = to_trust {
                self.trust_device(tid, &tname);
            }
            if let Some(tid) = to_untrust {
                self.untrust_device(tid);
            }
        });
    }

    /// Перезапустить приём подключений в фоне.
    ///
    /// Смена порта не должна оставлять «висеть» старый слушатель: сначала закрываем
    /// прежний приём и ждём освобождения порта, потом запускаем новый.
    fn restart_host(&mut self) {
        let rt = self.rt.clone();
        let ctx = self.ctx.clone();
        let port = self.settings.lan_port;
        self.push_log(format!(
            "Перезапускаю приём подключений на порту {port}: старый приём закрывается…"
        ));
        std::thread::spawn(move || host::restart(&rt, ctx));
    }

    /// Добавить устройство в доверенные и сохранить настройки.
    fn trust_device(&mut self, id_value: u32, name: &str) {
        if id_value < 100_000_000 {
            return;
        }
        if let Ok(mut g) = self.ctx.cfg.lock() {
            g.trust(id_value, name);
            self.settings.trusted = g.trusted.clone();
        }
        self.ctx.save();
        audit::record(
            freodesk_core::audit::AuditRecord::new(
                freodesk_core::audit::AuditEvent::DeviceTrust,
                audit::session(),
                name,
            )
            .with_device(id::format_id(id_value)),
        );
        self.push_log(format!(
            "«{name}» (ID {}) добавлено в доверенные: подтверждение больше не потребуется.",
            id::format_id(id_value)
        ));
    }

    /// Убрать устройство из доверенных.
    fn untrust_device(&mut self, id_value: u32) {
        if let Ok(mut g) = self.ctx.cfg.lock() {
            g.untrust(id_value);
            self.settings.trusted = g.trusted.clone();
        }
        self.ctx.save();
        audit::record(
            freodesk_core::audit::AuditRecord::new(
                freodesk_core::audit::AuditEvent::DeviceRevoke,
                audit::session(),
                "владелец ПК",
            )
            .with_device(id::format_id(id_value)),
        );
        self.push_log(format!(
            "Устройство {} удалено из доверенных: снова потребуется подтверждение.",
            id::format_id(id_value)
        ));
    }

    // ------------------------------------------------------------------
    // Вкладка «Подключиться»
    // ------------------------------------------------------------------
    fn draw_connect(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Подключиться к другому компьютеру").strong().size(16.0));
            ui.label(
                egui::RichText::new(
                    "Введите 9-значный ID (через интернет, нужен сервер) или адрес: \
                     IP в локальной сети либо 127.0.0.1:порт для туннеля.",
                )
                .small()
                .weak(),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("ID или IP-адрес:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.connect_target)
                        .hint_text("123 456 789, 192.168.1.10 или 127.0.0.1:21115")
                        .desired_width(240.0),
                );
            });
            ui.label(
                egui::RichText::new(
                    "Внутри локальной сети — IP компьютера (192.168.1.10). Через интернет без \
                     своего сервера — туннель (Porthole, Tailscale, SSH): тогда адрес \
                     127.0.0.1:порт, проброшенный на этом компьютере. Адреса 192.168.x.x \
                     через интернет не работают.",
                )
                .small()
                .weak(),
            );
            ui.horizontal(|ui| {
                ui.label("PIN-код (если требуется):");
                ui.add(
                    egui::TextEdit::singleline(&mut self.connect_pin)
                        .hint_text("необязательно")
                        .desired_width(160.0),
                );
            });
            ui.label(egui::RichText::new("Доступы в этой сессии:").small().weak());
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.connect_control, "Управление");
                ui.checkbox(&mut self.connect_audio, "Звук");
            });
            ui.label(
                egui::RichText::new(
                    "Без «Управления» сессия идёт в режиме просмотра: мышь и клавиатура на \
                     удалённый компьютер не отправляются. Без «Звука» звук с него не \
                     принимается. Хост со своей стороны тоже может выключить и то, и другое.",
                )
                .small()
                .weak(),
            );
            ui.add_space(4.0);
            let busy = self.session_active();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new(egui::RichText::new("Подключиться").strong()))
                    .clicked()
                {
                    self.begin_connect();
                }
                if busy && ui.button("Отключиться").clicked() {
                    self.ctx.request_disconnect();
                }
                if busy {
                    let allowed = !self.ctx.view_only.load(Ordering::SeqCst)
                        && self
                            .ctx
                            .remote_allows(freodesk_core::permissions::PermissionSet::SPECIAL_KEYS);
                    let response = ui.add_enabled(
                        allowed,
                        egui::Button::new("Ctrl+Alt+Del").small(),
                    );
                    if response
                        .on_hover_text(
                            "Отправить защищённое сочетание на удалённый компьютер \
                             (вход в систему, диспетчер задач, блокировка). Нужно право \
                             «служебные клавиши» в профиле прав; на удалённом ПК ещё нужны \
                             права администратора или запуск как служба.",
                        )
                        .clicked()
                    {
                        self.ctx.send_input(Message::SpecialKey {
                            kind: freodesk_core::protocol::special_key::CTRL_ALT_DEL,
                        });
                        self.push_log("Отправлено Ctrl+Alt+Del".to_string());
                    }
                }
                if busy {
                    // Режим можно переключать на ходу — прямо с этой стороны.
                    let viewing = self.ctx.view_only.load(Ordering::SeqCst);
                    let label = if viewing {
                        "Режим: просмотр"
                    } else {
                        "Режим: управление"
                    };
                    if ui
                        .button(label)
                        .on_hover_text(
                            "Просмотр — мышь и клавиатура на удалённый компьютер не уходят, \
                             видна только картинка. Управление — вернуться к работе.",
                        )
                        .clicked()
                    {
                        let now_view = !viewing;
                        self.ctx.view_only.store(now_view, Ordering::SeqCst);
                        self.ctx.send_input(Message::ControlRequest { want: !now_view });
                        self.push_log(if now_view {
                            "Режим просмотра: ввод не отправляется".to_string()
                        } else {
                            "Управление включено".to_string()
                        });
                    }
                }
                if !busy && ui.button("Проверить адрес").clicked() {
                    self.check_target();
                }
                if !busy && ui.button("Найти в сети").clicked() {
                    self.scan_lan();
                }
                if !self.status.is_empty() {
                    ui.label(egui::RichText::new(self.status.clone()).color(egui::Color32::from_rgb(120, 200, 255)));
                }
            });

            if busy {
                let profile = self.ctx.remote();
                if profile.kind != freodesk_core::permissions::ProfileKind::Full {
                    ui.label(
                        egui::RichText::new(format!(
                            "Права от удалённого ПК: {} — {}",
                            profile.kind.title(),
                            profile.permissions.describe()
                        ))
                        .small()
                        .color(egui::Color32::from_rgb(255, 190, 90)),
                    );
                }
            }

            if busy {
                ui.add_space(8.0);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.label(egui::RichText::new("Файлы").strong().size(16.0));
                    ui.label(
                        egui::RichText::new(
                            "Передача в обе стороны: файл, отправленный отсюда, появится у \
                             удалённой стороны, а присланные ею файлы складываются в \
                             «Загрузки\\Free-Desk».",
                        )
                        .small()
                        .weak(),
                    );
                    ui.horizontal(|ui| {
                        ui.label("Путь к файлу:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.file_path)
                                .hint_text("C:\\Users\\Имя\\Документы\\отчёт.pdf")
                                .desired_width(280.0),
                        );
                        let can_send = self
                            .ctx
                            .remote_allows(freodesk_core::permissions::PermissionSet::FILE_TRANSFER);
                        if ui
                            .add_enabled(can_send, egui::Button::new("Отправить"))
                            .on_disabled_hover_text(
                                "Удалённый ПК не разрешает передачу файлов (профиль прав)",
                            )
                            .clicked()
                        {
                            files::start_send(self.ctx.clone(), self.file_path.clone());
                        }
                        if ui.button("Выбрать файл…").clicked() {
                            if let Some(path) = rfd_like_pick() {
                                self.file_path = path;
                            }
                        }
                        if ui.button("Открыть папку").clicked() {
                            files::open_download_dir(&self.ctx);
                        }
                    });
                    let received = files::received_files();
                    if received.is_empty() {
                        ui.label(
                            egui::RichText::new("Принятых файлов пока нет.")
                                .small()
                                .weak(),
                        );
                    } else {
                        ui.label(egui::RichText::new("Принятые файлы:").small());
                        for (name, size) in received.iter().take(5) {
                            ui.label(format!("• {} — {}", name, files::human_size(*size)));
                        }
                        if received.len() > 5 {
                            ui.label(
                                egui::RichText::new(format!(
                                    "…и ещё {} — откройте папку",
                                    received.len() - 5
                                ))
                                .small()
                                .weak(),
                            );
                        }
                    }
                });
            }

            // --- печать: документы с удалённого ПК на принтер оператора ---
            if busy && self
                .ctx
                .remote_allows(freodesk_core::permissions::PermissionSet::PRINT)
            {
                // Копия списка: интерфейс внутри замыкания меняет self.
                let items: Vec<(u32, String, String)> = self
                    .prints
                    .iter()
                    .map(|item| (item.id, item.name.clone(), item.path.clone()))
                    .collect();
                if !self.printers_loaded {
                    self.printers_loaded = true;
                    self.printers = printing::list_printers();
                }
                ui.add_space(8.0);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.label(egui::RichText::new("Печать").strong().size(16.0));
                    ui.label(
                        egui::RichText::new(
                            "Документ, отправленный на принтер «Free-Desk Printer» на удалённом \
                             ПК, появляется здесь. Выберите свой принтер и нажмите «Печать».",
                        )
                        .small()
                        .weak(),
                    );
                    ui.horizontal(|ui| {
                        let selected = if self.settings.print_printer.is_empty() {
                            "Принтер по умолчанию".to_string()
                        } else {
                            self.settings.print_printer.clone()
                        };
                        let mut chosen = self.settings.print_printer.clone();
                        egui::ComboBox::from_id_source("print_printer")
                            .selected_text(selected)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut chosen,
                                    String::new(),
                                    "Принтер по умолчанию",
                                );
                                for name in self.printers.clone() {
                                    ui.selectable_value(&mut chosen, name.clone(), name);
                                }
                            });
                        if chosen != self.settings.print_printer {
                            self.settings.print_printer = chosen;
                            self.ctx.save();
                        }
                        if ui.button("Обновить список принтеров").clicked() {
                            self.printers = printing::list_printers();
                            if self.printers.is_empty() {
                                self.push_log("Принтеры не найдены".to_string());
                            }
                        }
                    });
                    if items.is_empty() {
                        ui.label(
                            egui::RichText::new("Заданий печати пока нет.")
                                .small()
                                .weak(),
                        );
                    }
                    let mut done: Vec<u32> = Vec::new();
                    for (id, name, path) in &items {
                        ui.horizontal(|ui| {
                            ui.label(format!("• {name} — {path}"));
                            if ui.button("Печать").clicked() {
                                let printer = self.settings.print_printer.clone();
                                let (ok, note) = match printing::print_file(path, &printer) {
                                    Ok(()) => (
                                        true,
                                        format!(
                                            "отправлено: {}",
                                            if printer.is_empty() {
                                                "принтер по умолчанию"
                                            } else {
                                                printer.as_str()
                                            }
                                        ),
                                    ),
                                    Err(e) => (false, e),
                                };
                                audit::record(
                                    freodesk_core::audit::AuditRecord::new(
                                        freodesk_core::audit::AuditEvent::PrintJob,
                                        audit::session(),
                                        "я (оператор)",
                                    )
                                    .with_result(if ok { "ok" } else { "error" })
                                    .with_detail("file", name.clone())
                                    .with_detail("note", note.clone()),
                                );
                                self.ctx.send_input(Message::PrintResult {
                                    id: *id,
                                    ok,
                                    note: note.clone(),
                                });
                                self.push_log(if ok {
                                    format!("Документ «{name}» отправлен на печать")
                                } else {
                                    format!("Не удалось напечатать «{name}»: {note}")
                                });
                                if ok {
                                    done.push(*id);
                                }
                            }
                            if ui.button("Удалить").clicked() {
                                let _ = std::fs::remove_file(path);
                                done.push(*id);
                            }
                        });
                    }
                    if !done.is_empty() {
                        self.prints.retain(|item| !done.contains(&item.id));
                    }
                });
            }

            let recent = self.ctx.snapshot().recent_targets;
            if !recent.is_empty() {
                ui.add_space(6.0);
                ui.label(egui::RichText::new("Недавние адреса:").strong());
                for target in recent {
                    if ui.button(target.clone()).clicked() {
                        self.connect_target = target;
                    }
                }
            }

            let peers: Vec<freodesk_core::discovery::LanPeer> = self
                .ctx
                .lan_peers
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            if !peers.is_empty() {
                ui.add_space(6.0);
                ui.label(egui::RichText::new("Найдены в локальной сети:").strong());
                for peer in peers {
                    let label = format!(
                        "{} — ID {} ({})",
                        peer.name,
                        id::format_id(peer.id),
                        peer.target()
                    );
                    if ui.button(label).clicked() {
                        self.connect_target = peer.target();
                    }
                }
            }
        });

        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(
                "Как это работает: соединение всегда защищено сквозным шифрованием \
                 (X25519 + ChaCha20-Poly1305). Сервер лишь помогает найти компьютеры \
                 друг друга и, если прямое соединение невозможно, передаёт шифрованный поток.",
            )
            .small()
            .weak(),
        );
    }

    fn begin_connect(&mut self) {
        let target_text = self.connect_target.trim().to_string();
        if target_text.is_empty() {
            self.error = Some("Укажите ID или IP-адрес".to_string());
            return;
        }
        let pin = {
            let p = self.connect_pin.trim().to_string();
            if p.is_empty() {
                None
            } else {
                Some(p)
            }
        };

        let target = match id::parse_id(&target_text) {
            Some(host_id) => Target::ById(host_id),
            None => Target::Lan(target_text.clone()),
        };

        if matches!(target, Target::ById(_)) && !self.ctx.snapshot().server_configured() {
            self.error = Some(
                "Для подключения по ID нужен свой сервер сигналинга. Укажите адрес сервера \
                 в разделе «Настройки» или подключитесь по IP-адресу в локальной сети."
                    .to_string(),
            );
            return;
        }

        if let Ok(mut g) = self.ctx.cfg.lock() {
            g.last_target = target_text.clone();
            g.remember_target(&target_text);
            self.settings.recent_targets = g.recent_targets.clone();
        }
        self.ctx.save();
        self.push_log("Начинаю подключение…");
        client::connect(
            &self.rt,
            self.ctx.clone(),
            target,
            pin,
            self.connect_control,
            self.connect_audio,
        );
    }

    /// Найти компьютеры Free-Desk в локальной сети.
    fn scan_lan(&mut self) {
        let ctx = self.ctx.clone();
        if let Ok(mut g) = ctx.lan_peers.lock() {
            g.clear();
        }
        self.push_log("Ищу компьютеры Free-Desk в локальной сети (4 секунды)…");
        self.status = "Поиск…".to_string();
        self.rt.spawn(async move {
            match freodesk_core::discovery::scan(std::time::Duration::from_secs(4)).await {
                Ok(peers) => {
                    if peers.is_empty() {
                        ctx.log(
                            "В локальной сети Free-Desk не найден. Проверьте, что на том \
                             компьютере запущен Free-Desk с включённым приёмом подключений \
                             и поиском в сети (Настройки → Сеть), что оба устройства в одной \
                             сети и брандмауэр не блокирует UDP 21118.",
                        );
                    } else {
                        for peer in &peers {
                            ctx.log(format!(
                                "Найден компьютер: {} — ID {} ({})",
                                peer.name,
                                freodesk_core::id::format_id(peer.id),
                                peer.target()
                            ));
                        }
                    }
                    if let Ok(mut g) = ctx.lan_peers.lock() {
                        *g = peers;
                    }
                }
                Err(e) => ctx.error(format!(
                    "Поиск в локальной сети не удался: {e}. Закройте другие копии Free-Desk и повторите."
                )),
            }
            ctx.status("");
        });
    }

    /// Проверить, отвечает ли компьютер по указанному адресу (без входа в сеанс).
    fn check_target(&mut self) {
        let text = self.connect_target.trim().to_string();
        if text.is_empty() {
            self.error = Some("Укажите IP-адрес компьютера".to_string());
            return;
        }
        if id::parse_id(&text).is_some() {
            self.error = Some(
                "Проверка работает для IP-адреса. Подключение по ID идёт через сервер \
                 сигналинга — проверьте, что он запущен и доступен."
                    .to_string(),
            );
            return;
        }
        if let (Some(ours), Some(theirs)) = (subnet(&self.local_ip), subnet(&text)) {
            if ours != theirs {
                self.push_log(format!(
                    "⚠ Адрес {text} в другой подсети, чем этот компьютер ({}). \
                     Скорее всего, компьютер в другой сети или IP введён неверно.",
                    self.local_ip
                ));
            }
        }
        let port = self.ctx.snapshot().lan_port;
        let ctx = self.ctx.clone();
        self.push_log(format!("Проверяю доступность {text}…"));
        self.status = "Проверка…".to_string();
        self.rt.spawn(async move {
            let verdict = freodesk_core::client::check_port(&text, port).await;
            ctx.status("");
            ctx.log(verdict);
        });
    }

    // ------------------------------------------------------------------
    // Вкладка «Настройки»
    // ------------------------------------------------------------------
    fn draw_settings(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Сеть").strong());
            ui.horizontal(|ui| {
                ui.label("Свой сервер сигналинга (домен или IP):");
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.server_host)
                        .hint_text("например, мои-сервер.ру")
                        .desired_width(240.0),
                );
            });
            ui.horizontal(|ui| {
                ui.label("Порт сигналинга:");
                let mut p = self.settings.signal_port.to_string();
                if ui
                    .add(egui::TextEdit::singleline(&mut p).desired_width(80.0))
                    .changed()
                {
                    if let Ok(v) = p.parse::<u16>() {
                        self.settings.signal_port = v;
                    }
                }
                ui.label("Порт ретрансляции:");
                let mut r = self.settings.relay_port.to_string();
                if ui
                    .add(egui::TextEdit::singleline(&mut r).desired_width(80.0))
                    .changed()
                {
                    if let Ok(v) = r.parse::<u16>() {
                        self.settings.relay_port = v;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Порт прямых подключений (LAN):");
                let mut p = self.settings.lan_port.to_string();
                if ui
                    .add(egui::TextEdit::singleline(&mut p).desired_width(80.0))
                    .changed()
                {
                    if let Ok(v) = p.parse::<u16>() {
                        self.settings.lan_port = v;
                    }
                }
                let mut accept = self.settings.accept_lan;
                if ui.checkbox(&mut accept, "Принимать подключения в локальной сети").changed() {
                    self.settings.accept_lan = accept;
                }
                let mut discover = self.settings.lan_discovery;
                if ui
                    .checkbox(&mut discover, "Быть видимым для поиска в сети")
                    .changed()
                {
                    self.settings.lan_discovery = discover;
                }
            });
            ui.label(
                egui::RichText::new(
                    "Поиск избавляет от ручного ввода IP-адресов: другие компьютеры с Free-Desk \
                     находят этот компьютер кнопкой «Найти в сети» (UDP 21118). Передаются только \
                     ID, имя и порт — без PIN и содержимого экрана.",
                )
                .small()
                .weak(),
            );
        });

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Качество трансляции").strong());
            ui.add(egui::Slider::new(&mut self.settings.fps, 5..=60).text("кадров в секунду"));
            ui.add(egui::Slider::new(&mut self.settings.quality, 20..=95).text("качество JPEG"));
            ui.label(
                egui::RichText::new(
                    "На слабых каналах уменьшите частоту и качество — картинка станет плавнее.",
                )
                .small()
                .weak(),
            );
        });

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Управление").strong());
            ui.add(
                egui::Slider::new(&mut self.settings.owner_return_delay_ms, 0..=3000)
                    .text("задержка возврата управления владельцу, мс"),
            );
            ui.label(
                egui::RichText::new(
                    "Как только вы шевельнёте своей мышью или нажмёте клавишу, управление \
                     вернётся к вам на это время, как в AnyDesk.",
                )
                .small()
                .weak(),
            );
            let mut intercept = self.settings.intercept_hotkeys;
            if ui
                .checkbox(
                    &mut intercept,
                    "Перехватывать локальные горячие клавиши (Alt+Tab, Win, Ctrl+Alt+Del)",
                )
                .changed()
            {
                self.settings.intercept_hotkeys = intercept;
                hotkeys::set_enabled(intercept && self.session_active());
            }
            ui.label(
                egui::RichText::new(
                    "Пока галочка включена и окно Free-Desk активно, клавиши уходят на \
                     удалённый ПК физическими скан-кодами: Alt+Tab, Win+D, Win+L работают \
                     там, а не на этом компьютере. Ctrl+Alt+Del отправляется отдельной \
                     командой и требует прав администратора на удалённой стороне.",
                )
                .small()
                .weak(),
            );
            let mut allow = self.settings.allow_input_by_default;
            if ui
                .checkbox(&mut allow, "Разрешать ввод с удалённого компьютера сразу")
                .changed()
            {
                self.settings.allow_input_by_default = allow;
                self.ctx.input_allowed.store(allow, Ordering::SeqCst);
            }
        });

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Профиль прав для подключений").strong());
            let current = freodesk_core::permissions::ProfileKind::from_u8(self.settings.profile_kind);
            let mut chosen = current;
            egui::ComboBox::from_id_source("profile_kind")
                .selected_text(current.title())
                .show_ui(ui, |ui| {
                    for kind in freodesk_core::permissions::ProfileKind::ALL {
                        ui.selectable_value(&mut chosen, kind, kind.title());
                    }
                });
            let mut changed = chosen != current;
            if changed {
                self.settings.profile_kind = chosen.to_u8();
                if chosen != freodesk_core::permissions::ProfileKind::Custom {
                    self.settings.custom_permissions = chosen.permissions().bits();
                }
            }
            if chosen == freodesk_core::permissions::ProfileKind::Custom {
                use freodesk_core::permissions::PermissionSet;
                let mut bits = PermissionSet::from_bits(self.settings.custom_permissions);
                let mut flags = [
                    ("Смотреть экран", PermissionSet::VIEW_SCREEN),
                    ("Управлять мышью и клавиатурой", PermissionSet::CONTROL_INPUT),
                    ("Читать буфер обмена", PermissionSet::CLIPBOARD_READ),
                    ("Писать в буфер обмена", PermissionSet::CLIPBOARD_WRITE),
                    ("Передавать файлы", PermissionSet::FILE_TRANSFER),
                    ("Передавать звук", PermissionSet::AUDIO),
                    ("Печатать на принтере оператора", PermissionSet::PRINT),
                    ("Служебные клавиши (Ctrl+Alt+Del)", PermissionSet::SPECIAL_KEYS),
                    ("Горячие клавиши", PermissionSet::HOTKEYS),
                ];
                for (title, flag) in flags.iter_mut() {
                    let mut on = bits.has(*flag);
                    if ui.checkbox(&mut on, *title).changed() {
                        bits = if on {
                            bits.with(*flag)
                        } else {
                            bits.without(*flag)
                        };
                        changed = true;
                    }
                }
                if changed {
                    self.settings.custom_permissions = bits.bits();
                }
            }
            if changed {
                self.ctx.set_grant(self.settings.permission_profile());
                self.ctx.save();
            }
            let profile = self.settings.permission_profile();
            ui.label(
                egui::RichText::new(format!("Разрешено: {}", profile.permissions.describe()))
                    .small()
                    .weak(),
            );
            ui.label(
                egui::RichText::new(
                    "Профиль действует на новые подключения к этому компьютеру. Только просмотр \
                     закрывает ввод, файлы, печать и горячие клавиши; агент проверяет каждое \
                     действие сам, поэтому запрет не зависит от версии клиента.",
                )
                .small()
                .weak(),
            );
        });

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Звук").strong());
            let mut sound = self.settings.audio_enabled;
            if ui
                .checkbox(&mut sound, "Передавать звук с этого компьютера")
                .changed()
            {
                self.settings.audio_enabled = sound;
                self.ctx.audio_enabled.store(sound, Ordering::SeqCst);
            }
            ui.label(
                egui::RichText::new(
                    "Подключённый компьютер услышит звук, который играет на этом ПК \u{2014} музыка, \
                     видео, уведомления. Клиент может выключить приём звука у себя: галочка \
                     при подключении или кнопка звука на телефоне. Захват идёт через WASAPI \
                     (loopback), качество — 16 бит, без перекодирования в тяжёлые форматы.",
                )
                .small()
                .weak(),
            );
        });

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Печать оператору").strong());
            let mut allow = self.settings.allow_print;
            if ui
                .checkbox(
                    &mut allow,
                    "Разрешить печать документов с этого ПК на принтер оператора",
                )
                .changed()
            {
                self.settings.allow_print = allow;
                self.ctx.save();
            }
            ui.label(
                egui::RichText::new(
                    "По умолчанию выключено. Кроме этой галочки нужно право «печать» в \
                     профиле прав — без него задание не уйдёт даже при включённой галочке.",
                )
                .small()
                .weak(),
            );
            ui.horizontal(|ui| {
                if ui.button("Установить принтер «Free-Desk Printer»").clicked() {
                    match printing::install_virtual_printer() {
                        Ok(text) => self.push_log(format!(
                            "Принтер «{}» готов: {}",
                            printing::PRINTER_NAME,
                            text.trim()
                        )),
                        Err(e) => self.push_log(format!(
                            "Не удалось установить принтер: {e}. Запустите Free-Desk от имени \
                             администратора."
                        )),
                    }
                }
                if ui.button("Открыть папку заданий").clicked() {
                    #[cfg(windows)]
                    {
                        let _ = std::process::Command::new("explorer")
                            .arg(printing::spool_dir())
                            .spawn();
                    }
                }
            });
            ui.label(
                egui::RichText::new(format!(
                    "Папка заданий: {} — всё, что печатается на «{}», появляется здесь и \
                     уходит оператору во время сессии.",
                    printing::spool_dir().display(),
                    printing::PRINTER_NAME
                ))
                .small()
                .weak(),
            );
        });

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("SSO (необязательно)").strong());
            ui.label(
                egui::RichText::new(
                    "Если сервер включает SSO, без токена он не зарегистрирует устройство. \
                     Получите токен у провайдера (браузер, страница входа) и вставьте его сюда — \
                     сервер сам проверит токен и определит роль. ID и PIN продолжают работать \
                     как раньше: SSO ничего не заменяет, только добавляет проверку.",
                )
                .small()
                .weak(),
            );
            let mut token = self.settings.sso_token.clone();
            if ui
                .add(
                    egui::TextEdit::singleline(&mut token)
                        .hint_text("access token провайдера SSO")
                        .password(true)
                        .desired_width(320.0),
                )
                .changed()
            {
                self.settings.sso_token = token.trim().to_string();
                self.ctx.save();
            }
            ui.label(
                egui::RichText::new(
                    "Токен хранится в freodesk.json рядом с программой. Берите короткоживущий \
                     токен и удаляйте его из настроек после работы.",
                )
                .small()
                .weak(),
            );
        });

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Устройства и условный доступ").strong());
            let registry = devices::snapshot();
            if registry.devices.is_empty() {
                ui.label(
                    egui::RichText::new(
                        "Пока никто не подключался: список появится после первого подключения.",
                    )
                    .small()
                    .weak(),
                );
            } else {
                let mut changed = false;
                for device in registry.devices.iter().take(12) {
                    ui.horizontal(|ui| {
                        ui.label(format!(
                            "{} — ID {}, {}, {}",
                            device.label(),
                            id::format_id(device.id),
                            device.state.title(),
                            if device.last_ip.is_empty() {
                                "адрес неизвестен".to_string()
                            } else {
                                device.last_ip.clone()
                            }
                        ));
                        let mut state = device.state;
                        egui::ComboBox::from_id_source(format!("dev_state_{}", device.id))
                            .selected_text(state.title())
                            .show_ui(ui, |ui| {
                                for option in
                                    [TrustState::Unknown, TrustState::Trusted, TrustState::Blocked]
                                {
                                    ui.selectable_value(&mut state, option, option.title());
                                }
                            });
                        if state != device.state {
                            devices::set_trust(device.id, state);
                            audit::record(
                                freodesk_core::audit::AuditRecord::new(
                                    if state == TrustState::Blocked {
                                        freodesk_core::audit::AuditEvent::DeviceRevoke
                                    } else {
                                        freodesk_core::audit::AuditEvent::DeviceTrust
                                    },
                                    audit::session(),
                                    "владелец ПК",
                                )
                                .with_device(id::format_id(device.id))
                                .with_detail("state", state.title()),
                            );
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("теги:").small());
                        let mut tags = device.tags.join(", ");
                        if ui
                            .add(egui::TextEdit::singleline(&mut tags).desired_width(180.0))
                            .changed()
                        {
                            let list: Vec<String> = tags
                                .split(',')
                                .map(|item| item.trim().to_string())
                                .filter(|item| !item.is_empty())
                                .collect();
                            devices::set_meta(device.id, list, device.group.clone());
                        }
                        ui.label(egui::RichText::new("группа:").small());
                        let mut group = device.group.clone();
                        if ui
                            .add(egui::TextEdit::singleline(&mut group).desired_width(120.0))
                            .changed()
                        {
                            devices::set_meta(device.id, device.tags.clone(), group);
                        }
                    });
                }
                if changed {
                    self.push_log("Состояние устройства изменено".to_string());
                }
            }

            ui.add_space(6.0);
            ui.label(egui::RichText::new("Политика доступа").strong());
            let mut policy = self.policy.clone();
            let mut dirty = false;
            if ui
                .checkbox(&mut policy.enabled, "Проверять условия доступа")
                .changed()
            {
                dirty = true;
            }
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("ОС:").small());
                let mut allow_os = policy.allow_os.join(", ");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut allow_os)
                            .hint_text("windows, android")
                            .desired_width(200.0),
                    )
                    .changed()
                {
                    policy.allow_os = allow_os
                        .split(',')
                        .map(|item| item.trim().to_lowercase())
                        .filter(|item| !item.is_empty())
                        .collect();
                    dirty = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Минимальная версия клиента:").small());
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut policy.min_version)
                            .hint_text("0.4.0")
                            .desired_width(90.0),
                    )
                    .changed()
                {
                    dirty = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Адреса:").small());
                let mut allow_ips = policy.allow_ips.join(", ");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut allow_ips)
                            .hint_text("192.168., 10.0.0.")
                            .desired_width(200.0),
                    )
                    .changed()
                {
                    policy.allow_ips = allow_ips
                        .split(',')
                        .map(|item| item.trim().to_string())
                        .filter(|item| !item.is_empty())
                        .collect();
                    dirty = true;
                }
            });
            let mut hours_on = policy.hours.is_some();
            if ui.checkbox(&mut hours_on, "Только в заданные часы").changed() {
                policy.hours = if hours_on { Some((9, 18)) } else { None };
                dirty = true;
            }
            if let Some((from, to)) = policy.hours {
                let mut range = (from, to);
                ui.horizontal(|ui| {
                    ui.add(egui::Slider::new(&mut range.0, 0..=23).text("с"));
                    ui.add(egui::Slider::new(&mut range.1, 0..=24).text("до"));
                });
                if range != (from, to) {
                    policy.hours = Some(range);
                    dirty = true;
                }
            }
            if ui
                .checkbox(&mut policy.require_sso, "Требовать вход через SSO")
                .changed()
            {
                dirty = true;
            }
            let mut action = policy.on_mismatch;
            egui::ComboBox::from_id_source("policy_action")
                .selected_text(action.title())
                .show_ui(ui, |ui| {
                    for option in [MismatchAction::Deny, MismatchAction::ViewOnly] {
                        ui.selectable_value(&mut action, option, option.title());
                    }
                });
            if action != policy.on_mismatch {
                policy.on_mismatch = action;
                dirty = true;
            }
            if dirty {
                self.policy = policy.clone();
                devices::set_policy(policy);
            }
            ui.label(
                egui::RichText::new(
                    "Условия проверяются при подключении: ОС, версия клиента, адрес и время \
                     суток. При несоответствии устройство либо не подключается, либо получает \
                     только просмотр — оба случая пишутся в журнал. Заблокированное в списке \
                     устройство не подключается даже с верным PIN.",
                )
                .small()
                .weak(),
            );
        });

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Журнал событий").strong());
            let mut enabled = self.settings.audit_enabled;
            if ui
                .checkbox(
                    &mut enabled,
                    "Вести журнал (audit.jsonl рядом с программой)",
                )
                .changed()
            {
                self.settings.audit_enabled = enabled;
                if enabled {
                    audit::init(
                        config::app_dir(),
                        self.settings.audit_max_mb.max(1) * 1024 * 1024,
                        self.settings.audit_retention_days,
                    );
                } else {
                    audit::disable();
                }
                self.ctx.save();
            }
            ui.horizontal(|ui| {
                ui.add(
                    egui::Slider::new(&mut self.settings.audit_max_mb, 1..=64)
                        .text("МБ до ротации"),
                );
                ui.add(
                    egui::Slider::new(&mut self.settings.audit_retention_days, 0..=365)
                        .text("дней хранения"),
                );
            });
            ui.label(
                egui::RichText::new(
                    "Пишутся только факты: начало и конец сессии, вход и отказ, смена прав, \
                     файлы, печать, служебные и горячие клавиши, доверие к устройству. \
                     Содержимое буфера обмена, файлов и нажатых клавиш не записывается никогда.",
                )
                .small()
                .weak(),
            );
            ui.horizontal(|ui| {
                if ui.button("Открыть папку").clicked() {
                    if let Some(dir) = audit::dir() {
                        #[cfg(windows)]
                        {
                            let _ = std::process::Command::new("explorer").arg(dir).spawn();
                        }
                        #[cfg(not(windows))]
                        {
                            let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
                        }
                    }
                }
                if ui.button("Экспорт JSONL").clicked() {
                    let dest = files::download_dir().join(format!(
                        "freodesk-audit-{}.jsonl",
                        freodesk_core::audit::timestamp_now()
                            .replace(['-', ':'], "")
                            .replace('T', "-")
                            .replace('Z', "")
                    ));
                    match audit::export(&dest) {
                        Ok(lines) => self.push_log(format!(
                            "Журнал выгружен: {} строк в {}",
                            lines,
                            dest.display()
                        )),
                        Err(e) => self.push_log(format!("Не удалось выгрузить журнал: {e}")),
                    }
                }
            });
            let records = audit::recent(15);
            if records.is_empty() {
                ui.label(egui::RichText::new("Записей пока нет").small().weak());
            } else {
                egui::ScrollArea::vertical()
                    .max_height(160.0)
                    .show(ui, |ui| {
                        for record in records.iter().rev() {
                            ui.label(egui::RichText::new(record.summary()).small().monospace());
                        }
                    });
            }
        });

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Доверенные устройства").strong());
            ui.label(
                egui::RichText::new(
                    "Эти устройства подключаются к этому компьютеру без запроса подтверждения — \
                     удобно для собственного телефона или второго ПК. Ограничение по времени \
                     (задержка возврата управления владельцу) и кнопки на плашке сессии \
                     продолжают работать.",
                )
                .small()
                .weak(),
            );
            let trusted = self.ctx.snapshot().trusted;
            if trusted.is_empty() {
                ui.label(
                    egui::RichText::new(
                        "Пока никого нет. Добавить можно здесь по ID, из истории подключений \
                         или галочкой в запросе на подключение.",
                    )
                    .small()
                    .weak(),
                );
            } else {
                let mut remove: Option<u32> = None;
                for device in &trusted {
                    ui.horizontal(|ui| {
                        let name = if device.name.trim().is_empty() {
                            "устройство".to_string()
                        } else {
                            device.name.clone()
                        };
                        ui.label(format!("{name} — ID {}", id::format_id(device.id)));
                        if ui.small_button("Убрать доверие").clicked() {
                            remove = Some(device.id);
                        }
                    });
                }
                if let Some(device_id) = remove {
                    self.untrust_device(device_id);
                }
            }
            ui.horizontal(|ui| {
                ui.label("Доверять устройству с ID:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.trust_input)
                        .hint_text("123 456 789")
                        .desired_width(140.0),
                );
                if ui.button("Добавить").clicked() {
                    match id::parse_id(&self.trust_input) {
                        Some(device_id) => {
                            let name = "устройство по ID".to_string();
                            self.trust_input.clear();
                            self.trust_device(device_id, &name);
                        }
                        None => {
                            self.error =
                                Some("ID должен состоять из 9 цифр".to_string());
                        }
                    }
                }
            });
        });

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Интерфейс").strong());
            let mut show_warning = !self.warning_collapsed;
            if ui
                .checkbox(&mut show_warning, "Показывать предупреждение безопасности")
                .changed()
            {
                self.warning_collapsed = !show_warning;
                if let Ok(mut g) = self.ctx.cfg.lock() {
                    g.warning_ack = self.warning_collapsed;
                }
                self.ctx.save();
            }
            ui.label(
                egui::RichText::new(
                    "Плашка активной сессии — отдельное окно; она больше не висит поверх всех \
                     программ, её можно перекрыть или свернуть.",
                )
                .small()
                .weak(),
            );
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Применить и сохранить").clicked() {
                self.apply_settings();
            }
            if ui.button("Вернуть значения по умолчанию").clicked() {
                let id_keep = self.ctx.snapshot().id;
                let mut fresh = Config::new_with_defaults();
                fresh.id = id_keep;
                fresh.server_host = self.settings.server_host.clone();
                self.settings = fresh;
                self.apply_settings();
            }
            ui.label(egui::RichText::new("Настройки сохраняются в freodesk.json").small().weak());
        });
    }

    fn apply_settings(&mut self) {
        let was_running = self.ctx.host_running.load(Ordering::SeqCst);
        if let Ok(mut g) = self.ctx.cfg.lock() {
            let id_keep = g.id;
            let mut new_cfg = self.settings.clone();
            new_cfg.id = id_keep;
            new_cfg.pin = g.pin.clone();
            new_cfg.auth_mode = g.auth_mode.clone();
            // Доверенные устройства и недавние адреса меняются на лету — берём актуальные.
            new_cfg.trusted = g.trusted.clone();
            new_cfg.recent_targets = g.recent_targets.clone();
            self.settings = new_cfg.clone();
            *g = new_cfg;
        }
        self.ctx
            .owner_delay_ms
            .store(self.settings.owner_return_delay_ms, Ordering::SeqCst);
        self.ctx
            .audio_enabled
            .store(self.settings.audio_enabled, Ordering::SeqCst);
        self.ctx.save();
        if was_running {
            // Сначала закрывается старый приём (вместе со старым портом), затем открывается новый.
            self.restart_host();
        }
        self.push_log("Настройки сохранены");
    }

    // ------------------------------------------------------------------
    // Просмотр удалённого экрана (клиент)
    // ------------------------------------------------------------------
    fn draw_viewer(&mut self, ui: &mut egui::Ui) {
        // Декодируем новый кадр в текстуру.
        if let Some(frame) = self.pending_frame.take() {
            if let Ok(img) = image::load_from_memory(&frame.jpeg) {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color =
                    egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                self.texture = Some(ui.ctx().load_texture(
                    "remote_screen",
                    color,
                    egui::TextureOptions::LINEAR,
                ));
                self.tex_size = (frame.width, frame.height);
                self.cursor_pos = (frame.cursor.0, frame.cursor.1);
                self.cursor_shape = frame.cursor.2;
            }
        }
        if self.fps_mark.elapsed().as_secs() >= 1 {
            self.remote_fps = self.frames_in_second as f32 / self.fps_mark.elapsed().as_secs_f32();
            self.frames_in_second = 0;
            self.fps_mark = Instant::now();
        }

        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "Просмотр: {}×{} · {:.0} кадр/с",
                    self.tex_size.0, self.tex_size.1, self.remote_fps
                ))
                .small()
                .weak(),
            );
            if !self.ctx.input_allowed.load(Ordering::SeqCst) {
                ui.label(
                    egui::RichText::new("ввод заблокирован владельцем")
                        .small()
                        .color(egui::Color32::from_rgb(255, 170, 120)),
                );
            }
        });

        let (tw, th) = (self.tex_size.0 as f32, self.tex_size.1 as f32);
        if tw < 1.0 || th < 1.0 {
            ui.label("Ожидание изображения с удалённого компьютера…");
            return;
        }

        let avail = ui.available_size();
        let scale = (avail.x / tw).min(avail.y / th).clamp(0.05, 4.0);
        let size = egui::vec2(tw * scale, th * scale);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());

        let painter = ui.painter();
        painter.rect_filled(rect, egui::Rounding::same(4.0), egui::Color32::BLACK);
        if let Some(tex) = &self.texture {
            painter.image(
                tex.id(),
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        // Курсор удалённого ПК.
        let cx = rect.min.x + self.cursor_pos.0 as f32 * scale;
        let cy = rect.min.y + self.cursor_pos.1 as f32 * scale;
        painter.line_segment(
            [egui::pos2(cx, cy), egui::pos2(cx + 10.0, cy + 16.0)],
            egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(255, 255, 255)),
        );
        if response.hovered() {
            ui.output_mut(|o| o.cursor_icon = cursor_icon(self.cursor_shape));
        }

        if response.clicked() || response.dragged() {
            response.request_focus();
        }

        // Мышь: координаты пересчитываем в пиксели удалённого экрана.
        if let Some(pos) = response.hover_pos() {
            let px = ((pos.x - rect.min.x) / scale).clamp(0.0, tw - 1.0) as u16;
            let py = ((pos.y - rect.min.y) / scale).clamp(0.0, th - 1.0) as u16;
            self.ctx.send_input(Message::MouseMove { x: px, y: py });
        }
        let primary = ui.input(|i| i.pointer.primary_down());
        let secondary = ui.input(|i| i.pointer.secondary_down());
        if primary && !self.primary_down && response.hovered() {
            self.primary_down = true;
            self.ctx.send_input(Message::MouseButton {
                button: freodesk_core::protocol::mouse_button::LEFT,
                down: true,
            });
        } else if !primary && self.primary_down {
            self.primary_down = false;
            self.ctx.send_input(Message::MouseButton {
                button: freodesk_core::protocol::mouse_button::LEFT,
                down: false,
            });
        }
        if secondary && !self.secondary_down && response.hovered() {
            self.secondary_down = true;
            self.ctx.send_input(Message::MouseButton {
                button: freodesk_core::protocol::mouse_button::RIGHT,
                down: true,
            });
        } else if !secondary && self.secondary_down {
            self.secondary_down = false;
            self.ctx.send_input(Message::MouseButton {
                button: freodesk_core::protocol::mouse_button::RIGHT,
                down: false,
            });
        }
        if response.hovered() {
            let scroll = ui.input(|i| i.raw_scroll_delta.y);
            if scroll.abs() > 1.0 {
                let notches = (scroll / 40.0).round() as i16;
                let notches = if notches == 0 {
                    scroll.signum() as i16
                } else {
                    notches
                };
                self.ctx.send_input(Message::MouseWheel { delta: notches });
            }
        }

        // Клавиатура.
        if response.has_focus() {
            self.sync_modifiers(ui);
            let events = ui.input(|i| i.events.clone());
            for ev in events {
                match ev {
                    egui::Event::Text(text) => {
                        for ch in text.chars() {
                            if ch.is_control() {
                                continue;
                            }
                            self.ctx.send_input(Message::KeyEvent {
                                vk_code: 0,
                                down: true,
                                unicode: Some(ch),
                            });
                            self.ctx.send_input(Message::KeyEvent {
                                vk_code: 0,
                                down: false,
                                unicode: Some(ch),
                            });
                        }
                    }
                    egui::Event::Key {
                        key,
                        pressed,
                        repeat: _,
                        ..
                    } => {
                        if let Some(vk) = egui_key_to_vk(key) {
                            self.ctx.send_input(Message::KeyEvent {
                                vk_code: vk,
                                down: pressed,
                                unicode: None,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Панель сессии на стороне владельца ПК: что происходит, кому отправить файл.
    fn draw_host_session(&mut self, ui: &mut egui::Ui) {
        let allowed = self.ctx.input_allowed.load(Ordering::SeqCst);
        let remote = self.ctx.remote_active.load(Ordering::SeqCst);
        ui.horizontal(|ui| {
            let text = if !allowed {
                "Ввод с удалённого устройства заблокирован"
            } else if remote {
                "Удалённое устройство управляет этим компьютером"
            } else {
                "Удалённое устройство смотрит экран"
            };
            let color = if !allowed {
                egui::Color32::from_rgb(230, 160, 120)
            } else {
                egui::Color32::from_rgb(120, 200, 140)
            };
            ui.label(egui::RichText::new(text).color(color).strong());
            if ui
                .button(if allowed {
                    "Заблокировать ввод"
                } else {
                    "Разрешить ввод"
                })
                .clicked()
            {
                let now = !allowed;
                self.ctx.input_allowed.store(now, Ordering::SeqCst);
                self.ctx.send_input(Message::InputToggle { allowed: now });
                self.push_log(if now {
                    "Ввод с удалённого устройства разрешён".to_string()
                } else {
                    "Ввод с удалённого устройства заблокирован".to_string()
                });
            }
        });
        ui.label(
            egui::RichText::new(
                "Пошевелите своей мышью или нажмите клавишу, чтобы мгновенно вернуть управление себе.",
            )
            .small()
            .weak(),
        );

        ui.add_space(6.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Отправить файл на устройство").strong().size(15.0));
            ui.label(
                egui::RichText::new(
                    "Файл придёт на подключённое устройство: на телефоне он появится по кнопке \
                     «Принятые» на экране подключения, на втором ПК — в «Загрузки\\Free-Desk».",
                )
                .small()
                .weak(),
            );
            ui.horizontal(|ui| {
                ui.label("Путь к файлу:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.file_path)
                        .hint_text("C:\\Users\\Имя\\Документы\\отчёт.pdf")
                        .desired_width(300.0),
                );
                let can_send = !self.ctx.view_only.load(Ordering::SeqCst)
                    && self.ctx.remote_allows(freodesk_core::permissions::PermissionSet::FILE_TRANSFER);
                if ui
                    .add_enabled(can_send, egui::Button::new("Отправить"))
                    .on_disabled_hover_text("Удалённое устройство не разрешает передачу файлов")
                    .clicked()
                {
                    files::start_send(self.ctx.clone(), self.file_path.clone());
                }
                if ui.button("Выбрать файл…").clicked() {
                    if let Some(path) = rfd_like_pick() {
                        self.file_path = path;
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui.button("Открыть папку принятых файлов").clicked() {
                    files::open_download_dir(&self.ctx);
                }
                let received = files::received_files();
                ui.label(
                    egui::RichText::new(format!("Принято файлов: {}", received.len()))
                        .small()
                        .weak(),
                );
            });
            let received = files::received_files();
            for (name, size) in received.iter().take(4) {
                ui.label(egui::RichText::new(format!("• {name} — {}", files::human_size(*size))).small());
            }
        });
    }

    /// Передать нажатия модификаторов (Ctrl, Alt, Shift, Win).
    fn sync_modifiers(&mut self, ui: &egui::Ui) {
        let m = ui.input(|i| i.modifiers);
        let prev = self.last_modifiers;
        const VK_SHIFT: u16 = 0x10;
        const VK_CONTROL: u16 = 0x11;
        const VK_MENU: u16 = 0x12;
        const VK_LWIN: u16 = 0x5B;
        let table = [
            (VK_CONTROL, prev.ctrl, m.ctrl),
            (VK_MENU, prev.alt, m.alt),
            (VK_SHIFT, prev.shift, m.shift),
            (VK_LWIN, prev.mac_cmd || prev.command, m.mac_cmd || m.command),
        ];
        for (vk, before, now) in table {
            if before != now {
                self.ctx.send_input(Message::KeyEvent {
                    vk_code: vk,
                    down: now,
                    unicode: None,
                });
            }
        }
        self.last_modifiers = m;
    }

    // ------------------------------------------------------------------
    // Плавающая плашка активной сессии
    // ------------------------------------------------------------------
    fn draw_session_bar(&mut self, egui_ctx: &egui::Context) {
        if !self.session_active() {
            return;
        }
        let ctx = self.ctx.clone();
        let name = ctx.peer_label();
        let via = ctx.peer_via_label();
        let mut disconnect_clicked = false;
        let mut toggle_input = false;

        egui_ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("freodesk_session_bar"),
            egui::ViewportBuilder::default()
                .with_title("Free-Desk — активная сессия")
                .with_inner_size([440.0, 148.0])
                .with_min_inner_size([380.0, 130.0])
                .with_decorations(false)
                .with_resizable(false),
            |bar_ctx, _class| {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::none()
                            .fill(egui::Color32::from_rgb(26, 29, 35))
                            .rounding(egui::Rounding::same(10.0))
                            .inner_margin(egui::Margin::same(12.0)),
                    )
                    .show(bar_ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("Активная сессия")
                                    .small()
                                    .color(egui::Color32::from_rgb(120, 200, 255)),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(via.clone())
                                            .small()
                                            .color(egui::Color32::GRAY),
                                    );
                                },
                            );
                        });
                        ui.label(egui::RichText::new(name.clone()).size(17.0).strong());
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("Отключиться")
                                            .strong()
                                            .color(egui::Color32::WHITE),
                                    )
                                    .fill(egui::Color32::from_rgb(190, 50, 45))
                                    .min_size(egui::vec2(140.0, 30.0)),
                                )
                                .clicked()
                            {
                                disconnect_clicked = true;
                            }
                            let allow = ctx.input_allowed.load(Ordering::SeqCst);
                            if ui
                                .add(
                                    egui::Button::new(if allow {
                                        "Заблокировать ввод"
                                    } else {
                                        "Разрешить ввод"
                                    })
                                    .min_size(egui::vec2(160.0, 30.0)),
                                )
                                .clicked()
                            {
                                toggle_input = true;
                            }
                        });
                    });
            },
        );

        if disconnect_clicked {
            self.ctx.request_disconnect();
            self.push_log("Отключение по команде пользователя");
        }
        if toggle_input {
            let now = !self.ctx.input_allowed.load(Ordering::SeqCst);
            self.ctx.input_allowed.store(now, Ordering::SeqCst);
        }
    }

    fn draw_dialogs(&mut self, egui_ctx: &egui::Context) {
        if let Some(err) = self.error.clone() {
            let mut open = true;
            egui::Window::new("Сообщение")
                .collapsible(false)
                .resizable(true)
                .default_width(460.0)
                .max_width(560.0)
                .open(&mut open)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(egui_ctx, |ui| {
                    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(err.clone())
                                .color(egui::Color32::from_rgb(255, 180, 160)),
                        );
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Закрыть").clicked() {
                            self.error = None;
                        }
                        if ui.button("Скопировать текст").clicked() {
                            ui.output_mut(|o| o.copied_text = err.clone());
                        }
                    });
                });
            if !open {
                self.error = None;
            }
        }

        if self.approval.is_some() {
            let (name, cid) = match self.approval.as_ref() {
                Some(a) => (a.client_name.clone(), a.client_id),
                None => (String::new(), 0),
            };
            let mut answer: Option<bool> = None;
            let mut trust = self.approval_trust;
            egui::Window::new("Запрос на подключение")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(egui_ctx, |ui| {
                    ui.label(egui::RichText::new(format!("«{name}»")).strong().size(16.0));
                    ui.label(format!("ID: {}", id::format_id(cid)));
                    ui.add_space(6.0);
                    ui.label(
                        "Этот пользователь хочет увидеть ваш экран и управлять компьютером. \
                         Принимайте подключения только от тех, кому полностью доверяете.",
                    );
                    ui.checkbox(
                        &mut trust,
                        "Доверять этому устройству — больше не спрашивать",
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::Button::new(egui::RichText::new("Принять").strong()))
                            .clicked()
                        {
                            answer = Some(true);
                        }
                        if ui.button("Отклонить").clicked() {
                            answer = Some(false);
                        }
                    });
                });
            self.approval_trust = trust;
            if let Some(a) = answer {
                if let Some(req) = self.approval.take() {
                    let _ = req.respond.send(a);
                    self.push_log(if a {
                        "Подключение разрешено пользователем"
                    } else {
                        "Подключение отклонено пользователем"
                    });
                }
                if a && trust {
                    self.trust_device(cid, &name);
                }
                self.approval_trust = false;
            }
        }
    }

    fn draw_logs(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("logs")
            .exact_height(140.0)
            .frame(egui::Frame::none().fill(egui::Color32::from_rgb(20, 22, 26)).inner_margin(8.0))
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("Журнал").small().weak());
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for line in &self.logs {
                            ui.label(egui::RichText::new(line).small().monospace());
                        }
                    });
            });
    }
}

impl eframe::App for App {
    fn update(&mut self, egui_ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Перехват горячих клавиш живёт только во время сессии и не в режиме просмотра:
        // иначе клавиатура этого компьютера осталась бы «глухой».
        hotkeys::set_enabled(
            self.settings.intercept_hotkeys
                && self.session_active()
                && !self.ctx.view_only.load(Ordering::SeqCst),
        );
        self.drain_events(egui_ctx);
        self.draw_header(egui_ctx);
        self.draw_logs(egui_ctx);

        if self.session_active() {
            egui::CentralPanel::default().show(egui_ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!("Сессия: {}", self.ctx.peer_label()))
                            .strong()
                            .size(16.0),
                    );
                    ui.label(
                        egui::RichText::new(self.ctx.peer_via_label())
                            .small()
                            .weak(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("Отключиться")
                                        .strong()
                                        .color(egui::Color32::WHITE),
                                )
                                .fill(egui::Color32::from_rgb(190, 50, 45)),
                            )
                            .clicked()
                        {
                            self.ctx.request_disconnect();
                        }
                    });
                });
                ui.separator();
                if self.ctx.input_connected() && self.show_viewer {
                    self.draw_viewer(ui);
                } else if self.ctx.input_connected() {
                    ui.label("Просмотр скрыт.");
                    if ui.button("Показать экран").clicked() {
                        self.show_viewer = true;
                    }
                } else {
                    self.draw_host_session(ui);
                }
            });
        } else {
            egui::CentralPanel::default().show(egui_ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.selectable_label(self.tab == Tab::Main, "Главная").clicked() {
                        self.tab = Tab::Main;
                    }
                    if ui
                        .selectable_label(self.tab == Tab::Connect, "Подключиться")
                        .clicked()
                    {
                        self.tab = Tab::Connect;
                    }
                    if ui
                        .selectable_label(self.tab == Tab::Settings, "Настройки")
                        .clicked()
                    {
                        self.tab = Tab::Settings;
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    match self.tab {
                        Tab::Main => self.draw_main(ui),
                        Tab::Connect => self.draw_connect(ui),
                        Tab::Settings => self.draw_settings(ui),
                    }
                });
            });
        }

        self.draw_session_bar(egui_ctx);
        self.draw_dialogs(egui_ctx);

        // Периодическая перерисовка для обновления кадров и статусов.
        egui_ctx.request_repaint_after(std::time::Duration::from_millis(30));
    }
}

// ----------------------------------------------------------------------
// Вспомогательные функции
// ----------------------------------------------------------------------

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "C:\\Windows\\Fonts\\arial.ttf",
        "C:\\Windows\\Fonts\\tahoma.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("cyrillic".to_owned(), egui::FontData::from_owned(bytes));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "cyrillic".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("cyrillic".to_owned());
            break;
        }
    }
    ctx.set_fonts(fonts);
}

fn chrono_like_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let secs_of_day = now % 86_400;
    let h = (secs_of_day / 3600 + 3) % 24; // московское время как ориентир
    let m = (secs_of_day % 3600) / 60;
    let s = secs_of_day % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

fn gen_pin() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let pin: u32 = rng.gen_range(100_000..1_000_000);
    pin.to_string()
}

/// Первые три октета IPv4 — так сравниваем подсети («192.168.1.x»).
fn subnet(addr: &str) -> Option<(u8, u8, u8)> {
    let ip = addr.split(':').next()?.trim();
    let mut parts = ip.split('.');
    let a = parts.next()?.parse::<u8>().ok()?;
    let b = parts.next()?.parse::<u8>().ok()?;
    let c = parts.next()?.parse::<u8>().ok()?;
    parts.next()?.parse::<u8>().ok()?;
    Some((a, b, c))
}

fn local_ip() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    socket.local_addr().ok().map(|a| a.ip().to_string())
}

/// Форма курсора удалённого ПК -> значок курсора в интерфейсе.
/// Файловый диалог Windows без сторонних библиотек: PowerShell + OpenFileDialog.
fn rfd_like_pick() -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = "Add-Type -AssemblyName System.Windows.Forms; \
            $d = New-Object System.Windows.Forms.OpenFileDialog; \
            $d.Title = 'Выберите файл для отправки'; \
            if ($d.ShowDialog() -eq 'OK') { $d.FileName }";
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if path.is_empty() {
            None
        } else {
            Some(path)
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn cursor_icon(shape: u8) -> egui::CursorIcon {
    use freodesk_core::protocol::cursor_shape as cs;
    match shape {
        cs::IBEAM => egui::CursorIcon::Text,
        cs::HAND => egui::CursorIcon::PointingHand,
        cs::SIZE_ALL => egui::CursorIcon::Move,
        cs::SIZE_NS => egui::CursorIcon::ResizeVertical,
        cs::SIZE_WE => egui::CursorIcon::ResizeHorizontal,
        cs::SIZE_NWSE => egui::CursorIcon::ResizeNwSe,
        cs::SIZE_NESW => egui::CursorIcon::ResizeNeSw,
        cs::CROSSHAIR => egui::CursorIcon::Crosshair,
        cs::WAIT => egui::CursorIcon::Wait,
        cs::HELP => egui::CursorIcon::Help,
        cs::NO => egui::CursorIcon::NotAllowed,
        _ => egui::CursorIcon::Default,
    }
}

/// Соответствие клавиш egui виртуальным кодам Windows.
fn egui_key_to_vk(key: egui::Key) -> Option<u16> {
    use egui::Key;
    let vk = match key {
        Key::Enter => 0x0D,
        Key::Tab => 0x09,
        Key::Escape => 0x1B,
        Key::Backspace => 0x08,
        Key::Delete => 0x2E,
        Key::Space => 0x20,
        Key::Insert => 0x2D,
        Key::Home => 0x24,
        Key::End => 0x23,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::ArrowUp => 0x26,
        Key::ArrowDown => 0x28,
        Key::ArrowLeft => 0x25,
        Key::ArrowRight => 0x27,
        Key::F1 => 0x70,
        Key::F2 => 0x71,
        Key::F3 => 0x72,
        Key::F4 => 0x73,
        Key::F5 => 0x74,
        Key::F6 => 0x75,
        Key::F7 => 0x76,
        Key::F8 => 0x77,
        Key::F9 => 0x78,
        Key::F10 => 0x79,
        Key::F11 => 0x7A,
        Key::F12 => 0x7B,
        _ => {
            let name = format!("{key:?}");
            let chars: Vec<char> = name.chars().collect();
            if chars.len() == 1 {
                let c = chars[0].to_ascii_uppercase();
                if c.is_ascii_alphanumeric() {
                    return Some(c as u16);
                }
            }
            return None;
        }
    };
    Some(vk)
}
