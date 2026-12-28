//! Сторона владельца ПК: приём прямых подключений (LAN) и подключений
//! через сервер сигналинга, трансляция экрана, приём ввода и
//! перехват управления владельцем.

use crate::audit;
use crate::audio;
use crate::capture::{self, Capture};
use crate::ctx::{ApprovalRequestUi, Ctx, UiEvent};
use crate::devices;
use crate::files;
use crate::history;
use crate::input;
use crate::owner::OwnerMonitor;
use crate::printing;
use freodesk_core::net::{ChannelReader, ChannelWriter, Transport};
use freodesk_core::audit::AuditEvent;
use freodesk_core::permissions::{PermissionSet, PermissionProfile};
use freodesk_core::protocol::{scan_flags, special_key, AuthMode, Message};
use freodesk_core::session::{self, ApprovalRequest};
use freodesk_core::signaling::SignalingClient;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Mutex};

/// Текущий час по местному времени (0–23) — для условного доступа по времени.
fn local_hour() -> u8 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Смещение берём из переменной TZ-среды Windows через локальное время системы.
    let offset_min = local_offset_minutes();
    let local = (secs as i64 + offset_min * 60).rem_euclid(86_400);
    ((local / 3600) % 24) as u8
}

/// Смещение местного времени относительно UTC в минутах.
fn local_offset_minutes() -> i64 {
    #[cfg(windows)]
    {
        // GetTimeZoneInformation через PowerShell слишком дорого на каждое подключение,
        // поэтому читаем смещение один раз и держим в статике.
        static OFFSET: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
        *OFFSET.get_or_init(|| {
            let output = std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "(Get-Date).Offset.TotalMinutes",
                ])
                .output();
            match output {
                Ok(out) => String::from_utf8_lossy(&out.stdout)
                    .trim()
                    .parse::<f64>()
                    .map(|v| v as i64)
                    .unwrap_or(0),
                Err(_) => 0,
            }
        })
    }
    #[cfg(not(windows))]
    {
        0
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn host_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Компьютер".to_string())
}

/// Запустить приём подключений.
pub fn start(rt: &tokio::runtime::Runtime, ctx: Arc<Ctx>) {
    if ctx.host_running.load(Ordering::SeqCst) {
        return;
    }
    let cfg = ctx.snapshot();
    // Новый номер запуска: все задачи прошлого запуска увидят расхождение и завершатся.
    let generation = ctx.host_generation.fetch_add(1, Ordering::SeqCst) + 1;
    ctx.host_cancel.store(false, Ordering::SeqCst);
    ctx.host_running.store(true, Ordering::SeqCst);

    if cfg.accept_lan {
        rt.spawn(lan_listener(ctx.clone(), cfg.clone(), generation));
        if cfg.lan_discovery {
            rt.spawn(discovery_announce(ctx.clone(), cfg.clone(), generation));
        }
    }
    if cfg.server_configured() {
        rt.spawn(signaling_loop(ctx.clone(), cfg, generation));
    } else {
        ctx.log("Сервер не настроен: работают только прямые подключения по локальной сети по IP-адресу.");
    }
}

/// Остановить приём подключений.
///
/// Кроме флага остановки увеличиваем номер запуска: все фоновые задачи
/// (слушатель порта, рассылка о себе, сигналинг) сразу становятся недействительными
/// и закрывают свои сокеты, даже если следом запустится новый приём.
pub fn stop(ctx: &Arc<Ctx>) {
    ctx.host_cancel.store(true, Ordering::SeqCst);
    ctx.host_generation.fetch_add(1, Ordering::SeqCst);
    ctx.host_running.store(false, Ordering::SeqCst);
    ctx.log("Приём подключений остановлен.");
}

/// Задачи какого запуска ещё работают?
fn is_current(ctx: &Ctx, generation: u64) -> bool {
    !ctx.host_cancel.load(Ordering::SeqCst)
        && ctx.host_generation.load(Ordering::SeqCst) == generation
}

/// Перезапустить приём подключений (например, после смены порта).
///
/// Ждём, пока старый слушатель действительно освободит порт, и только потом
/// запускаем новый — иначе на одном порту могли работать два слушателя сразу.
pub fn restart(rt: &tokio::runtime::Runtime, ctx: Arc<Ctx>) {
    // Тихая остановка: в журнале не нужно «остановлено», если сразу запускаем снова.
    ctx.host_cancel.store(true, Ordering::SeqCst);
    ctx.host_generation.fetch_add(1, Ordering::SeqCst);
    ctx.host_running.store(false, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(3);
    while ctx.lan_listening.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    start(rt, ctx);
}

async fn lan_listener(ctx: Arc<Ctx>, cfg: crate::config::Config, generation: u64) {
    let addr = format!("0.0.0.0:{}", cfg.lan_port);
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            ctx.error(format!(
                "Не удалось открыть порт {} для прямых подключений: {}. \
                 Проверьте, не запущена ли вторая копия Free-Desk и не занимает ли порт другая программа: \
                 подключиться к вам по IP сейчас невозможно.",
                cfg.lan_port, e
            ));
            if is_current(&ctx, generation) {
                ctx.host_running.store(false, Ordering::SeqCst);
            }
            return;
        }
    };
    ctx.lan_listening.store(true, Ordering::SeqCst);
    ctx.log(format!(
        "Прямые подключения по локальной сети: порт {}",
        cfg.lan_port
    ));
    loop {
        if !is_current(&ctx, generation) {
            break;
        }
        match tokio::time::timeout(Duration::from_millis(400), listener.accept()).await {
            Ok(Ok((stream, addr))) => {
                let _ = stream.set_nodelay(true);
                // Пишем в журнал сразу: так видно, дошло ли подключение до этого компьютера.
                ctx.log(format!("Входящее подключение с {addr} (локальная сеть)"));
                let ctx2 = ctx.clone();
                tokio::spawn(async move {
                    serve(
                        ctx2,
                        Transport::Tcp(stream),
                        "локальная сеть".to_string(),
                        addr.to_string(),
                    )
                    .await;
                });
            }
            Ok(Err(e)) => {
                ctx.error(format!("Ошибка приёма подключения: {e}"));
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            Err(_) => {}
        }
    }
    // Явно освобождаем порт: после смены настроек он должен закрыться.
    drop(listener);
    ctx.lan_listening.store(false, Ordering::SeqCst);
    ctx.log(format!(
        "Приём по локальной сети на порту {} закрыт.",
        cfg.lan_port
    ));
}

/// Сообщать о себе в локальной сети: раз в 3 секунды широковещательный UDP-пакет
/// с ID, именем и портом. Клиент на другом компьютере находит нас по кнопке
/// «Найти в сети» и не требует вводить IP-адрес вручную.
async fn discovery_announce(ctx: Arc<Ctx>, cfg: crate::config::Config, generation: u64) {
    let socket = match tokio::net::UdpSocket::bind(("0.0.0.0", 0)).await {
        Ok(s) => s,
        Err(e) => {
            ctx.log(format!("Поиск в локальной сети недоступен: {e}"));
            return;
        }
    };
    if socket.set_broadcast(true).is_err() {
        ctx.log("Поиск в локальной сети недоступен: широковещательная отправка запрещена.");
        return;
    }
    let payload = freodesk_core::discovery::payload(cfg.id, &host_name(), cfg.lan_port);
    let target = std::net::SocketAddr::from(([255, 255, 255, 255], freodesk_core::discovery::DISCOVERY_PORT));
    ctx.log(format!(
        "Поиск в локальной сети включён: другие компьютеры могут найти нас по ID {} (UDP {}).",
        freodesk_core::id::format_id(cfg.id),
        freodesk_core::discovery::DISCOVERY_PORT
    ));
    loop {
        if !is_current(&ctx, generation) {
            break;
        }
        let _ = socket.send_to(payload.as_bytes(), target).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    ctx.log("Рассылка о себе в локальной сети остановлена.");
}

/// Цикл работы с сервером сигналинга (переподключение при обрывах).
async fn signaling_loop(ctx: Arc<Ctx>, cfg: crate::config::Config, generation: u64) {
    loop {
        if !is_current(&ctx, generation) {
            break;
        }
        if let Err(e) = signaling_session(&ctx, &cfg, generation).await {
            if !is_current(&ctx, generation) {
                break;
            }
            ctx.error(format!("Сервер сигналинга: {e}"));
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn signaling_session(
    ctx: &Arc<Ctx>,
    cfg: &crate::config::Config,
    generation: u64,
) -> Result<(), String> {
    let mut client = SignalingClient::connect(&cfg.signal_addr())
        .await
        .map_err(|e| format!("не удалось подключиться к {}: {e}", cfg.signal_addr()))?;
    // Токен SSO (если задан в настройках) уходит вместе с регистрацией.
    let sso_token = if cfg.sso_token.trim().is_empty() {
        None
    } else {
        Some(cfg.sso_token.clone())
    };
    let reg = client
        .register(cfg.id, "tcp", sso_token.as_deref())
        .await
        .map_err(|e| format!("ошибка регистрации: {e}"))?;
    if reg.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(format!(
            "сервер отклонил регистрацию: {}",
            reg.get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("неизвестная причина")
        ));
    }
    if let Some(role) = reg.get("role").and_then(|r| r.as_str()) {
        if sso_token.is_some() {
            ctx.log(format!("SSO: сервер подтвердил вход, роль {role}"));
            ctx.sso_role.store(
                match role {
                    "admin" => 2,
                    "operator" => 1,
                    _ => 0,
                },
                Ordering::SeqCst,
            );
        }
    }
    ctx.log(format!(
        "Готов к подключениям по ID {} через сервер {}",
        freodesk_core::id::format_id(cfg.id),
        cfg.server_host
    ));

    loop {
        if !is_current(ctx, generation) {
            return Ok(());
        }
        let incoming =
            match tokio::time::timeout(Duration::from_secs(45), client.wait_incoming()).await {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => return Err(format!("соединение с сервером потеряно: {e}")),
                Err(_) => {
                    let _ = client.ping().await;
                    continue;
                }
            };
        let kind = incoming.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if kind == "incoming" {
            let from = incoming.get("from").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            ctx.status("Входящий запрос: соединение через сервер…");
            client
                .respond(from, true, "", "tcp")
                .await
                .map_err(|e| format!("не удалось ответить на запрос: {e}"))?;
            let srv = freodesk_core::client::ServerAddr::new(
                cfg.server_host.clone(),
                cfg.signal_port,
                cfg.relay_port,
            );
            match freodesk_core::client::relay_accept(&srv, cfg.id).await {
                Ok(transport) => {
                    let ctx2 = ctx.clone();
                    let peer_label = format!("сервер {}", cfg.server_host);
                    tokio::spawn(async move {
                        serve(
                            ctx2,
                            transport,
                            "через сервер (сквозное шифрование)".to_string(),
                            peer_label,
                        )
                        .await;
                    });
                }
                Err(e) => ctx.error(format!("Ретрансляция недоступна: {e}")),
            }
        } else if kind == "error" {
            ctx.error(format!(
                "Сервер: {}",
                incoming
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("ошибка")
            ));
        }
    }
}

/// Понятное объяснение того, почему рукопожатие не состоялось.
fn handshake_reason(e: &session::SessionError) -> String {
    match e {
        session::SessionError::Io(io)
            if io.kind() == std::io::ErrorKind::UnexpectedEof
                || io.kind() == std::io::ErrorKind::ConnectionReset
                || io.kind() == std::io::ErrorKind::ConnectionAborted =>
        {
            "клиент закрыл соединение, не закончив рукопожатие (другая версия Free-Desk, \
             подключилась не Free-Desk или обрыв сети)"
                .to_string()
        }
        session::SessionError::Io(io) => format!("обрыв сети: {io}"),
        other => format!("{other}"),
    }
}

/// Обслужить одно подключение (рукопожатие + сессия).
pub async fn serve(ctx: Arc<Ctx>, transport: Transport, via: String, peer: String) {
    let cfg = ctx.snapshot();
    let (sw, sh) = capture::screen_size();
    let auth_mode = if cfg.auth_mode == "pin" && cfg.pin.len() >= 4 {
        AuthMode::Pin
    } else {
        AuthMode::Approval
    };

    let (appr_tx, mut appr_rx) = mpsc::channel::<ApprovalRequest>(4);
    let ctx_appr = ctx.clone();
    let bridge = tokio::spawn(async move {
        while let Some(req) = appr_rx.recv().await {
            ctx_appr.emit(UiEvent::Approval(ApprovalRequestUi {
                client_name: req.client_name,
                client_id: req.client_id,
                respond: req.respond,
            }));
        }
    });

    let pin = if auth_mode == AuthMode::Pin {
        Some(cfg.pin.clone())
    } else {
        None
    };
    let trusted_ids: Vec<u32> = cfg.trusted.iter().map(|d| d.id).collect();
    // Заблокированные устройства отсекаются ещё до проверки PIN-кода.
    let blocked_ids = devices::blocked_ids();
    let seen = session::seen_slot();
    let result = session::host_handshake(
        transport,
        cfg.id,
        auth_mode,
        pin,
        (sw, sh),
        host_name(),
        false,
        trusted_ids,
        blocked_ids,
        Some(seen.clone()),
        appr_tx,
    )
    .await;
    bridge.abort();

    let hs = match result {
        Ok(h) => h,
        Err(e) => {
            let reason = handshake_reason(&e);
            // Даже неудачную попытку запоминаем: видно, кто и откуда стучался.
            let who = seen
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or(session::PeerIdentity {
                    id: 0,
                    name: String::new(),
                    os: String::new(),
                    version: String::new(),
                });
            audit::record(
                freodesk_core::audit::AuditRecord::new(AuditEvent::AuthFail, 0, who.name.clone())
                    .with_device(freodesk_core::id::format_id(who.id))
                    .with_result("denied")
                    .with_detail("reason", reason.clone())
                    .with_detail("addr", peer.clone()),
            );
            history::add(history::Entry {
                time_ms: history::now_ms(),
                name: who.name,
                id: who.id,
                addr: peer.clone(),
                via: via.clone(),
                result: reason.clone(),
                trusted: cfg.is_trusted(who.id),
                count: 1,
            });
            ctx.error(format!("Подключение не установлено: {reason}"));
            return;
        }
    };

    // Реестр устройств и условный доступ: ОС, версия, адрес, время суток.
    let peer_ip = peer
        .rsplit_once(':')
        .map(|(host, _)| host.to_string())
        .unwrap_or_else(|| peer.clone());
    let peer_ip = peer_ip.trim_matches(['[', ']']).to_string();
    let info = freodesk_core::devices::DeviceInfo {
        id: hs.peer_id,
        name: hs.peer_name.clone(),
        os: hs.peer_os.clone(),
        version: hs.peer_version.clone(),
        ip: peer_ip,
        hour: local_hour(),
    };
    let access = devices::remember(&info);
    let mut conditional_profile: Option<PermissionProfile> = None;
    match access {
        freodesk_core::devices::AccessDecision::Allow => {}
        freodesk_core::devices::AccessDecision::Deny(reason) => {
            audit::record(
                freodesk_core::audit::AuditRecord::new(
                    AuditEvent::AuthFail,
                    audit::session(),
                    hs.peer_name.clone(),
                )
                .with_device(freodesk_core::id::format_id(hs.peer_id))
                .with_result("denied")
                .with_detail("reason", reason.clone()),
            );
            let mut channel = hs.channel;
            let _ = channel.send(&Message::Disconnect { reason: 2 }).await;
            ctx.error(format!("Подключение отклонено политикой доступа: {reason}"));
            ctx.log(format!(
                "«{}» не прошло условный доступ: {reason}",
                hs.peer_name
            ));
            return;
        }
        freodesk_core::devices::AccessDecision::Downgrade(profile, reason) => {
            ctx.log(format!(
                "Условный доступ: {reason} — права понижены до «{}»",
                profile.label()
            ));
            audit::record(
                freodesk_core::audit::AuditRecord::new(
                    AuditEvent::PermissionChange,
                    audit::session(),
                    hs.peer_name.clone(),
                )
                .with_device(freodesk_core::id::format_id(hs.peer_id))
                .with_result("downgraded")
                .with_detail("reason", reason)
                .with_detail("profile", profile.label()),
            );
            conditional_profile = Some(profile);
        }
    }

    ctx.session_kill.store(false, Ordering::SeqCst);
    ctx.session_active.store(true, Ordering::SeqCst);
    ctx.remote_active.store(false, Ordering::SeqCst);
    let trusted_device = cfg.is_trusted(hs.peer_id);
    history::add(history::Entry {
        time_ms: history::now_ms(),
        name: hs.peer_name.clone(),
        id: hs.peer_id,
        addr: peer.clone(),
        via: via.clone(),
        result: if trusted_device {
            "подключено (доверенное устройство)".to_string()
        } else {
            "подключено".to_string()
        },
        trusted: trusted_device,
        count: 1,
    });
    if trusted_device && auth_mode == AuthMode::Approval {
        ctx.log(format!(
            "«{}» — доверенное устройство: подключено без запроса подтверждения.",
            hs.peer_name
        ));
    }
    ctx.set_session_peer(hs.peer_name.clone(), via.clone());
    let audit_session = audit::begin_session();
    audit::record(
        freodesk_core::audit::AuditRecord::new(
            AuditEvent::SessionStart,
            audit_session,
            hs.peer_name.clone(),
        )
        .with_device(freodesk_core::id::format_id(hs.peer_id))
        .with_detail("via", via.clone())
        .with_detail("peer", peer.clone()),
    );
    audit::record(
        freodesk_core::audit::AuditRecord::new(AuditEvent::AuthOk, audit_session, hs.peer_name.clone())
            .with_device(freodesk_core::id::format_id(hs.peer_id))
            .with_detail("mode", if trusted_device { "доверенное устройство" } else { "PIN или подтверждение" }),
    );
    ctx.emit(UiEvent::SessionStarted {
        peer_name: hs.peer_name.clone(),
        peer_id: hs.peer_id,
        via: via.clone(),
    });
    ctx.log(format!(
        "Подключён: {} (ID {}), {}",
        hs.peer_name,
        freodesk_core::id::format_id(hs.peer_id),
        via
    ));

    let (writer, mut reader) = hs.channel.split();
    let writer = Arc::new(Mutex::new(writer));

    // Профиль прав назначает владелец ПК; клиент узнаёт его первым сообщением
    // и показывает, что ему разрешено, а агент проверяет каждое действие сам.
    let mut profile: PermissionProfile = ctx.grant();
    if let Some(limited) = conditional_profile {
        profile.restrict(limited.permissions);
    }
    // Роль SSO «viewer» на этом ПК: управлять другими ему нельзя.
    if ctx.sso_role.load(Ordering::SeqCst) == 0 && !cfg.sso_token.trim().is_empty() {
        profile.restrict(freodesk_core::permissions::PermissionSet::from_bits(
            freodesk_core::permissions::PermissionSet::VIEW_SCREEN,
        ));
        ctx.log("SSO: роль viewer — сессия только в режиме просмотра".to_string());
    }
    {
        let _ = writer
            .lock()
            .await
            .send(&Message::Permissions { profile })
            .await;
    }
    ctx.log(format!("Профиль прав для подключения: {}", profile.label()));
    audit::record(
        freodesk_core::audit::AuditRecord::new(AuditEvent::PermissionChange, audit_session, "владелец ПК")
            .with_detail("profile", profile.label())
            .with_detail("allowed", profile.permissions.describe()),
    );
    if !profile.allows(PermissionSet::CONTROL_INPUT) {
        ctx.input_allowed.store(false, Ordering::SeqCst);
        ctx.log("Управление вводом закрыто профилем прав: сессия идёт в режиме просмотра".to_string());
    }

    // Очередь отправки из интерфейса хоста (например, файлов) — в тот же канал.
    let (host_out_tx, mut host_out_rx) = mpsc::channel::<Message>(64);
    ctx.set_session_out(Some(host_out_tx));
    let writer_host_out = writer.clone();
    let host_out_task = tokio::spawn(async move {
        while let Some(msg) = host_out_rx.recv().await {
            if writer_host_out.lock().await.send(&msg).await.is_err() {
                break;
            }
        }
    });

    // Виртуальная мышь клиента появляется там, где сейчас курсор ПК.
    let (host_cx, host_cy) = input::cursor_position();
    ctx.overlay.set_position(host_cx, host_cy);

    // --- трансляция экрана ---
    let stop_capture = Arc::new(AtomicBool::new(false));
    let (frame_tx, mut frame_rx) = mpsc::channel::<Message>(3);
    if profile.allows(PermissionSet::VIEW_SCREEN) {
        let stop = stop_capture.clone();
        let quality = cfg.quality;
        let fps = cfg.fps.clamp(1, 60);
        std::thread::spawn(move || capture_thread(stop, frame_tx, quality, fps));
    } else {
        drop(frame_tx);
        ctx.log("Профиль прав не разрешает просмотр экрана: трансляция выключена".to_string());
    }
    // Сколько кусков звука ждёт отправки: пока звук ждёт, видео не занимает канал.
    let audio_pending = Arc::new(AtomicU64::new(0));
    let ctx_video = ctx.clone();
    let writer_video = writer.clone();
    let audio_pending_video = audio_pending.clone();
    let video_task = tokio::spawn(async move {
        while let Some(msg) = frame_rx.recv().await {
            if ctx_video.session_kill.load(Ordering::SeqCst) {
                break;
            }
            // Даём дорогу звуку: ждём до 40 мс, пока он не отправится.
            for _ in 0..20 {
                if audio_pending_video.load(Ordering::SeqCst) == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            if writer_video.lock().await.send(&msg).await.is_err() {
                break;
            }
        }
    });

    // --- звук с компьютера ---
    // Захват идёт всегда, пока жива сессия, а отправляется только если включено
    // в настройках хоста и клиент не отказался от звука.
    let audio_stop = Arc::new(AtomicBool::new(false));
    // Пока клиент не попросил звук, ничего не отправляем.
    let audio_on = Arc::new(AtomicBool::new(false));
    let (audio_tx, mut audio_rx) = mpsc::channel::<audio::AudioChunk>(8);
    // Захват звука запускается при первом запросе от клиента: если звук не нужен,
    // звуковое устройство вообще не трогаем.
    let audio_hook = Arc::new(AudioHook {
        tx: audio_tx,
        stop: audio_stop.clone(),
        started: Arc::new(AtomicBool::new(false)),
        log: {
            let ctx_log = ctx.clone();
            Arc::new(move |text: String| ctx_log.log(text))
        },
    });
    let ctx_audio = ctx.clone();
    let writer_audio = writer.clone();
    let audio_on_task = audio_on.clone();
    let audio_task = tokio::spawn(async move {
        let mut seq: u32 = 0;
        let mut logged = false;
        while let Some(chunk) = audio_rx.recv().await {
            if ctx_audio.session_kill.load(Ordering::SeqCst) {
                break;
            }
            if !audio_on_task.load(Ordering::SeqCst)
                || !ctx_audio.audio_enabled.load(Ordering::SeqCst)
            {
                continue;
            }
            if !logged {
                logged = true;
                ctx_audio.log("Звук с компьютера передаётся".to_string());
            }
            let msg = Message::AudioFrame {
                seq,
                sample_rate: chunk.sample_rate,
                channels: chunk.channels,
                pcm: chunk.pcm,
            };
            seq = seq.wrapping_add(1);
            audio_pending.fetch_add(1, Ordering::SeqCst);
            let sent = writer_audio.lock().await.send(&msg).await;
            audio_pending.fetch_sub(1, Ordering::SeqCst);
            if sent.is_err() {
                break;
            }
        }
    });

    // --- сторож перехвата управления владельцем и буфер обмена ---
    let guard = Arc::new(ControlGuard::new());
    // Клиент может сам отказаться от управления (режим просмотра на телефоне).
    let client_control = Arc::new(AtomicBool::new(true));
    let guard_task = tokio::spawn(owner_guard(
        ctx.clone(),
        writer.clone(),
        guard.clone(),
        client_control.clone(),
    ));
    // Задания печати: только если владелец ПК разрешил печать и профиль прав её даёт.
    let print_stop = Arc::new(AtomicBool::new(false));
    if cfg.allow_print && profile.allows(PermissionSet::PRINT) {
        printing::spawn_spool_watcher(ctx.clone(), print_stop.clone());
        ctx.log(format!(
            "Печать разрешена: документы для «{}» уходят оператору из папки {}",
            printing::PRINTER_NAME,
            printing::spool_dir().display()
        ));
    }
    let clip_task = if profile.allows(PermissionSet::CLIPBOARD_READ) {
        tokio::spawn(clipboard_loop(ctx.clone(), writer.clone(), guard.clone()))
    } else {
        tokio::spawn(async {})
    };

    let reason = input_loop(
        &ctx,
        &mut reader,
        &writer,
        &guard,
        &client_control,
        &audio_on,
        &audio_hook,
    )
    .await;

    ctx.session_kill.store(true, Ordering::SeqCst);
    print_stop.store(true, Ordering::SeqCst);
    stop_capture.store(true, Ordering::SeqCst);
    audio_stop.store(true, Ordering::SeqCst);
    audio_task.abort();
    ctx.set_session_out(None);
    host_out_task.abort();
    video_task.abort();
    guard_task.abort();
    clip_task.abort();
    ctx.session_active.store(false, Ordering::SeqCst);
    ctx.remote_active.store(false, Ordering::SeqCst);
    ctx.overlay.clear();
    ctx.emit(UiEvent::SessionEnded {
        reason: reason.clone(),
    });
    audit::record(
        freodesk_core::audit::AuditRecord::new(AuditEvent::SessionEnd, audit_session, hs.peer_name.clone())
            .with_device(freodesk_core::id::format_id(hs.peer_id))
            .with_detail("reason", reason.clone()),
    );
    audit::end_session();
    ctx.log(format!("Сессия завершена: {reason}"));
}

/// Запуск захвата звука по требованию клиента.
struct AudioHook {
    tx: mpsc::Sender<audio::AudioChunk>,
    stop: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
    log: audio::AudioLog,
}

impl AudioHook {
    fn ensure_started(&self) {
        if !self.started.swap(true, Ordering::SeqCst) {
            audio::start_capture(self.stop.clone(), self.tx.clone(), self.log.clone());
        }
    }
}

/// Общее состояние управления между обработчиком ввода и сторожем владельца.
struct ControlGuard {
    start: Instant,
    blocked_until_ms: AtomicU64,
    last_inject_ms: AtomicU64,
    expected_cursor: StdMutex<(i32, i32)>,
    clipboard_seen: StdMutex<String>,
    last_takeover_log_ms: AtomicU64,
}

impl ControlGuard {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            blocked_until_ms: AtomicU64::new(0),
            last_inject_ms: AtomicU64::new(0),
            expected_cursor: StdMutex::new(input::cursor_position()),
            clipboard_seen: StdMutex::new(String::new()),
            last_takeover_log_ms: AtomicU64::new(0),
        }
    }

    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn is_blocked(&self) -> bool {
        self.now_ms() < self.blocked_until_ms.load(Ordering::SeqCst)
    }

    fn block_for(&self, delay_ms: u64) {
        self.blocked_until_ms
            .store(self.now_ms() + delay_ms, Ordering::SeqCst);
    }

    fn mark_inject(&self, pos: Option<(i32, i32)>) {
        self.last_inject_ms.store(self.now_ms(), Ordering::SeqCst);
        if let Some(p) = pos {
            if let Ok(mut e) = self.expected_cursor.lock() {
                *e = p;
            }
        }
    }

    fn expected(&self) -> (i32, i32) {
        self.expected_cursor
            .lock()
            .map(|e| *e)
            .unwrap_or((0, 0))
    }

    fn set_clipboard_seen(&self, text: String) {
        if let Ok(mut c) = self.clipboard_seen.lock() {
            *c = text;
        }
    }
}

fn dist(a: (i32, i32), b: (i32, i32)) -> i32 {
    (a.0 - b.0).abs().max((a.1 - b.1).abs())
}

/// Сторож: определяет, что владелец ПК взял управление обратно,
/// и следит за переключателем «Разрешить / Заблокировать ввод».
async fn owner_guard(
    ctx: Arc<Ctx>,
    writer: Arc<Mutex<ChannelWriter>>,
    guard: Arc<ControlGuard>,
    client_control: Arc<AtomicBool>,
) {
    let mut monitor = OwnerMonitor::new();
    let mut allowed_last = ctx.input_allowed.load(Ordering::SeqCst);
    let mut remote_reported = false;
    let mut suspicious_ticks = 0u32;
    loop {
        tokio::time::sleep(Duration::from_millis(40)).await;
        if ctx.session_kill.load(Ordering::SeqCst) {
            break;
        }

        // Виртуальная мышь клиента видна всё время, пока он не управляет:
        // в режиме просмотра, при блокировке ввода и после перехвата владельцем.
        let viewing = !client_control.load(Ordering::SeqCst);
        ctx.overlay.set_visible(
            viewing || !ctx.input_allowed.load(Ordering::SeqCst) || guard.is_blocked(),
        );

        // 1. Локальный ввод владельца.
        //
        // Сравнение положения курсора делаем «шире» (24 px), только когда мы давно
        // ничего не вводили, и требуем двух подряд срабатываний: иначе округление
        // координат и инерция вызывают ложные перехваты и управление «дёргается».
        let actual = input::cursor_position();
        let since_inject = guard
            .now_ms()
            .saturating_sub(guard.last_inject_ms.load(Ordering::SeqCst));
        // Если хук ввода работает, его отметка — самое надёжное: она не считает
        // внедрённый ввод, поэтому перехват срабатывает сразу, даже когда клиент
        // непрерывно двигает мышь. Запасной путь требует паузы в своём вводе.
        let local_input = monitor.poll_local_input();
        let hook = crate::owner::hook_ready();
        let mouse_diverged = dist(actual, guard.expected()) > 24 && (since_inject > 180 || hook);
        let keyboard_local = local_input && (since_inject > 300 || hook);

        if mouse_diverged {
            suspicious_ticks = suspicious_ticks.saturating_add(1);
        } else {
            suspicious_ticks = 0;
        }
        let owner_active = keyboard_local || suspicious_ticks >= 2;

        if owner_active {
            suspicious_ticks = 0;
            let delay = ctx.owner_delay_ms.load(Ordering::SeqCst);
            guard.block_for(delay);
            guard.mark_inject(Some(actual));
            let was_remote = ctx.remote_active.swap(false, Ordering::SeqCst);
            if was_remote || !remote_reported {
                let _ = writer
                    .lock()
                    .await
                    .send(&Message::OwnerTakeover { at_ms: now_ms() })
                    .await;
                let _ = writer
                    .lock()
                    .await
                    .send(&Message::ControlState {
                        owner_is_local: true,
                        input_allowed: ctx.input_allowed.load(Ordering::SeqCst),
                    })
                    .await;
                let now = guard.now_ms();
                if now.saturating_sub(guard.last_takeover_log_ms.load(Ordering::SeqCst)) > 2500 {
                    guard.last_takeover_log_ms.store(now, Ordering::SeqCst);
                    ctx.log("Владелец ПК перехватил управление".to_string());
                }
                ctx.emit(UiEvent::Control {
                    remote_active: false,
                    input_allowed: ctx.input_allowed.load(Ordering::SeqCst),
                });
            }
            remote_reported = false;
        }

        // 2. Сообщить клиенту об изменении режима ввода.
        let allowed = ctx.input_allowed.load(Ordering::SeqCst);
        if allowed != allowed_last {
            allowed_last = allowed;
            let _ = writer
                .lock()
                .await
                .send(&Message::InputToggle { allowed })
                .await;
            let _ = writer
                .lock()
                .await
                .send(&Message::ControlState {
                    owner_is_local: !ctx.remote_active.load(Ordering::SeqCst),
                    input_allowed: allowed,
                })
                .await;
            ctx.emit(UiEvent::Control {
                remote_active: ctx.remote_active.load(Ordering::SeqCst),
                input_allowed: allowed,
            });
            ctx.log(if allowed {
                "Ввод с удалённого компьютера разрешён".to_string()
            } else {
                "Ввод с удалённого компьютера заблокирован".to_string()
            });
        }
        remote_reported = true;
    }
}

/// Передача буфера обмена владельца клиенту (раз в 2 секунды).
async fn clipboard_loop(ctx: Arc<Ctx>, writer: Arc<Mutex<ChannelWriter>>, guard: Arc<ControlGuard>) {
    let mut clipboard = match arboard::Clipboard::new() {
        Ok(c) => c,
        Err(_) => return,
    };
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if ctx.session_kill.load(Ordering::SeqCst) {
            break;
        }
        if let Ok(text) = clipboard.get_text() {
            let seen = guard
                .clipboard_seen
                .lock()
                .map(|s| s.clone())
                .unwrap_or_default();
            if !text.is_empty() && text != seen && text.len() < 200_000 {
                guard.set_clipboard_seen(text.clone());
                if writer
                    .lock()
                    .await
                    .send(&Message::ClipboardText { text })
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
    }
}

fn capture_thread(stop: Arc<AtomicBool>, tx: mpsc::Sender<Message>, quality: u8, fps: u32) {
    let mut capture = match Capture::new() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Захват экрана недоступен: {e}");
            return;
        }
    };
    let frame_time = Duration::from_millis(1000 / fps.max(1) as u64);
    let mut seq: u64 = 0;
    while !stop.load(Ordering::SeqCst) {
        let started = Instant::now();
        if let Ok(img) = capture.next_frame() {
            let (w, h) = (img.width() as u16, img.height() as u16);
            if let Ok(jpeg) = freodesk_core::video::encode_jpeg(&img, quality) {
                let (cx, cy, shape) = input::cursor_info();
                let msg = Message::VideoFrame {
                    seq,
                    width: w,
                    height: h,
                    cursor_x: cx.clamp(0, 65535) as u16,
                    cursor_y: cy.clamp(0, 65535) as u16,
                    cursor_shape: shape,
                    jpeg,
                };
                seq = seq.wrapping_add(1);
                if tx.blocking_send(msg).is_err() {
                    break;
                }
            }
        } else {
            std::thread::sleep(Duration::from_millis(120));
        }
        let elapsed = started.elapsed();
        if elapsed < frame_time {
            std::thread::sleep(frame_time - elapsed);
        }
    }
}

async fn input_loop(
    ctx: &Arc<Ctx>,
    reader: &mut ChannelReader,
    writer: &Arc<Mutex<ChannelWriter>>,
    guard: &Arc<ControlGuard>,
    client_control: &Arc<AtomicBool>,
    audio_on: &Arc<AtomicBool>,
    audio_hook: &Arc<AudioHook>,
) -> String {
    let mut reason = "соединение закрыто удалённой стороной".to_string();
    loop {
        if ctx.session_kill.load(Ordering::SeqCst) {
            let _ = writer
                .lock()
                .await
                .send(&Message::Disconnect { reason: 0 })
                .await;
            return "отключено владельцем ПК".to_string();
        }
        let msg = match reader.recv().await {
            Ok(m) => m,
            // Неизвестное сообщение (более новая версия собеседника) — просто пропускаем.
            Err(e) if e.is_ignorable() => continue,
            Err(e) => return format!("соединение прервано: {e}"),
        };
        let perms = ctx.grant();
        let allowed = ctx.input_allowed.load(Ordering::SeqCst)
            && !guard.is_blocked()
            && client_control.load(Ordering::SeqCst)
            && perms.allows(PermissionSet::CONTROL_INPUT);
        ctx.overlay.set_visible(!allowed);
        match msg {
            Message::MouseMove { x, y } => {
                // Положение запоминаем всегда: в режиме просмотра и при блокировке
                // на экране ПК рисуется виртуальная мышь клиента.
                ctx.overlay.set_position(x as i32, y as i32);
                ctx.overlay.set_visible(!allowed);
                if allowed {
                    input::move_mouse(x as i32, y as i32);
                    guard.mark_inject(Some((x as i32, y as i32)));
                    ctx.remote_active.store(true, Ordering::SeqCst);
                }
            }
            Message::MouseButton { button, down } => {
                if allowed {
                    input::mouse_button_event(button, down);
                    guard.mark_inject(None);
                    ctx.remote_active.store(true, Ordering::SeqCst);
                }
            }
            Message::MouseWheel { delta } => {
                if allowed {
                    input::mouse_wheel(delta);
                    guard.mark_inject(None);
                }
            }
            Message::KeyEvent {
                vk_code,
                down,
                unicode,
            } => {
                if allowed {
                    input::key_event(vk_code, down, unicode);
                    guard.mark_inject(None);
                    ctx.remote_active.store(true, Ordering::SeqCst);
                }
            }
            Message::SpecialKey { kind } => {
                let denied = !perms.allows(PermissionSet::SPECIAL_KEYS) || !allowed;
                audit::record(
                    freodesk_core::audit::AuditRecord::new(
                        AuditEvent::SpecialKey,
                        audit::session(),
                        ctx.peer_label(),
                    )
                    .with_result(if denied { "denied" } else { "ok" })
                    .with_detail("key", if kind == special_key::CTRL_ALT_DEL { "ctrl+alt+del" } else { "другая" }),
                );
                if !perms.allows(PermissionSet::SPECIAL_KEYS) {
                    ctx.log("Служебная клавиша отклонена: профиль прав её не разрешает".to_string());
                } else if allowed {
                    if kind == special_key::CTRL_ALT_DEL {
                        match input::send_sas() {
                            Ok(()) => ctx.log("Отправлено Ctrl+Alt+Del".to_string()),
                            Err(e) => ctx.log(format!("Ctrl+Alt+Del: {e}")),
                        }
                    }
                    guard.mark_inject(None);
                    ctx.remote_active.store(true, Ordering::SeqCst);
                } else {
                    ctx.log("Ctrl+Alt+Del отклонено: ввод запрещён".to_string());
                }
            }
            Message::ScanKey {
                scan_code,
                flags,
                down,
            } => {
                if !perms.allows(PermissionSet::HOTKEYS) || !allowed {
                    audit::record(
                        freodesk_core::audit::AuditRecord::new(
                            AuditEvent::Hotkey,
                            audit::session(),
                            ctx.peer_label(),
                        )
                        .with_result("denied")
                        .with_detail("scan", format!("0x{scan_code:02x}")),
                    );
                }
                if !perms.allows(PermissionSet::HOTKEYS) {
                    ctx.log("Горячие клавиши отклонены: профиль прав их не разрешает".to_string());
                } else if allowed {
                    input::scan_key(scan_code, flags & scan_flags::EXTENDED != 0, down);
                    guard.mark_inject(None);
                    ctx.remote_active.store(true, Ordering::SeqCst);
                }
            }
            Message::ClipboardText { text } => {
                if !perms.allows(PermissionSet::CLIPBOARD_WRITE) {
                    // Текст буфера в журнал не пишем — только факт запрета.
                    audit::record(
                        freodesk_core::audit::AuditRecord::new(
                            AuditEvent::PermissionChange,
                            audit::session(),
                            ctx.peer_label(),
                        )
                        .with_result("denied")
                        .with_detail("action", "запись буфера обмена"),
                    );
                    continue;
                }
                guard.set_clipboard_seen(text.clone());
                if let Ok(mut clipboard) = arboard::Clipboard::new() {
                    let _ = clipboard.set_text(text);
                }
            }
            Message::Ping { ts } => {
                let _ = writer.lock().await.send(&Message::Pong { ts }).await;
            }
            Message::ControlRequest { want } => {
                let was = client_control.swap(want, Ordering::SeqCst);
                if was != want {
                    ctx.log(if want {
                        "Удалённая сторона включила управление".to_string()
                    } else {
                        "Удалённая сторона перешла в режим просмотра".to_string()
                    });
                    let allowed_now = want
                        && ctx.input_allowed.load(Ordering::SeqCst)
                        && !guard.is_blocked();
                    let _ = writer
                        .lock()
                        .await
                        .send(&Message::ControlState {
                            owner_is_local: !want,
                            input_allowed: allowed_now,
                        })
                        .await;
                    if !want {
                        ctx.remote_active.store(false, Ordering::SeqCst);
                    }
                    ctx.emit(UiEvent::Control {
                        remote_active: !want && ctx.remote_active.load(Ordering::SeqCst),
                        input_allowed: ctx.input_allowed.load(Ordering::SeqCst),
                    });
                }
            }
            Message::PrintResult { id, ok, note } => {
                audit::record(
                    freodesk_core::audit::AuditRecord::new(
                        AuditEvent::PrintJob,
                        audit::session(),
                        ctx.peer_label(),
                    )
                    .with_result(if ok { "ok" } else { "error" })
                    .with_detail("job", id.to_string())
                    .with_detail("note", note.clone()),
                );
                ctx.log(if ok {
                    format!("Оператор напечатал задание {id}: {note}")
                } else {
                    format!("Печать задания {id} не удалась: {note}")
                });
            }
            Message::FileStart { id, name, size } => {
                if perms.allows(PermissionSet::FILE_TRANSFER) {
                    audit::record(
                        freodesk_core::audit::AuditRecord::new(
                            AuditEvent::FileTransfer,
                            audit::session(),
                            ctx.peer_label(),
                        )
                        .with_result("ok")
                        .with_detail("file", name.clone())
                        .with_detail("size", size.to_string()),
                    );
                    files::begin(ctx, id, &name, size)
                } else {
                    audit::record(
                        freodesk_core::audit::AuditRecord::new(
                            AuditEvent::FileTransfer,
                            audit::session(),
                            ctx.peer_label(),
                        )
                        .with_result("denied")
                        .with_detail("file", name.clone()),
                    );
                    ctx.log("Передача файлов отклонена: профиль прав её не разрешает".to_string());
                }
            }
            Message::FileChunk { id, data } => {
                if perms.allows(PermissionSet::FILE_TRANSFER) {
                    files::write(id, &data)
                }
            }
            Message::FileEnd { id } => files::finish(ctx, id),
            Message::FileCancel { id, .. } => files::cancel(ctx, id),
            Message::AudioRequest { want } => {
                let host_allows =
                    ctx.audio_enabled.load(Ordering::SeqCst) && perms.allows(PermissionSet::AUDIO);
                let now_on = want && host_allows;
                audio_on.store(now_on, Ordering::SeqCst);
                if now_on {
                    audio_hook.ensure_started();
                }
                if want && !host_allows {
                    ctx.log(
                        "Клиент просит звук, но передача звука выключена в настройках"
                            .to_string(),
                    );
                } else {
                    ctx.log(if now_on {
                        "Клиент включил приём звука".to_string()
                    } else {
                        "Клиент выключил приём звука".to_string()
                    });
                }
            }
            Message::Disconnect { .. } => {
                reason = "удалённая сторона отключилась".to_string();
                return reason;
            }
            _ => {}
        }
    }
}
