//! Клиентская сторона в Windows-приложении: подключение (через ядро),
//! просмотр экрана и отправка ввода.

use crate::files;
use crate::audit;
use crate::ctx::{Ctx, FrameData, UiEvent};
use freodesk_core::client::ServerAddr;
use freodesk_core::protocol::Message;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

pub use freodesk_core::client::Target;

pub fn connect(
    rt: &tokio::runtime::Runtime,
    ctx: Arc<Ctx>,
    target: Target,
    pin: Option<String>,
    control: bool,
    audio: bool,
) {
    rt.spawn(async move {
        run(ctx, target, pin, control, audio).await;
    });
}

async fn run(
    ctx: Arc<Ctx>,
    target: Target,
    pin: Option<String>,
    control: bool,
    audio: bool,
) {
    let view_only = !control;
    let cfg = ctx.snapshot();
    let server = if cfg.server_configured() {
        Some(ServerAddr::new(
            cfg.server_host.clone(),
            cfg.signal_port,
            cfg.relay_port,
        ))
    } else {
        None
    };
    let via = match &target {
        Target::Lan(_) => "прямое подключение".to_string(),
        Target::ById(_) => "через сервер (сквозное шифрование)".to_string(),
    };

    ctx.session_kill.store(false, Ordering::SeqCst);
    ctx.status("Подключение…");

    let status_ctx = ctx.clone();
    let on_status = move |s: &str| status_ctx.status(s);
    let client_name = format!("{} ({})", crate::host::host_name(), cfg.id);

    // Токен SSO (если вставлен в настройках): сервер проверит его и вернёт роль.
    let sso_token = {
        let token = cfg.sso_token.trim().to_string();
        if token.is_empty() {
            None
        } else {
            Some(token)
        }
    };
    let hs = match freodesk_core::client::connect(
        &target,
        &server,
        cfg.id,
        client_name,
        pin,
        cfg.lan_port,
        &on_status,
        sso_token.as_deref(),
    )
    .await
    {
        Ok(h) => h,
        Err(e) => {
            ctx.error(e);
            ctx.status("");
            return;
        }
    };

    ctx.session_active.store(true, Ordering::SeqCst);
    ctx.view_only.store(view_only, Ordering::SeqCst);
    ctx.set_session_peer(hs.peer_name.clone(), via.clone());
    let audit_session = audit::begin_session();
    audit::record(
        freodesk_core::audit::AuditRecord::new(
            freodesk_core::audit::AuditEvent::SessionStart,
            audit_session,
            "я (оператор)",
        )
        .with_device(freodesk_core::id::format_id(hs.peer_id))
        .with_detail("peer", hs.peer_name.clone())
        .with_detail("via", via.clone()),
    );
    ctx.emit(UiEvent::SessionStarted {
        peer_name: hs.peer_name.clone(),
        peer_id: hs.peer_id,
        via: via.clone(),
    });
    ctx.log(format!(
        "Подключено к {} (ID {}), {}",
        hs.peer_name,
        freodesk_core::id::format_id(hs.peer_id),
        via
    ));

    let (writer, mut reader) = hs.channel.split();
    let writer = Arc::new(tokio::sync::Mutex::new(writer));

    if view_only {
        let _ = writer
            .lock()
            .await
            .send(&Message::ControlRequest { want: false })
            .await;
        ctx.log("Режим «только просмотр»: управление не отправляется".to_string());
    }
    if audio {
        let _ = writer
            .lock()
            .await
            .send(&Message::AudioRequest { want: true })
            .await;
        ctx.log("Приём звука включён".to_string());
    }
    let playback = if audio {
        Some(crate::audio::Playback::start())
    } else {
        None
    };

    // Канал отправки ввода из интерфейса в сеть.
    let (in_tx, mut in_rx) = mpsc::channel::<Message>(512);
    if let Ok(mut g) = ctx.input_tx.lock() {
        *g = Some(in_tx);
    }
    {
        let ctx_in = ctx.clone();
        let writer_in = writer.clone();
        tokio::spawn(async move {
            while let Some(msg) = in_rx.recv().await {
                if ctx_in.session_kill.load(Ordering::SeqCst) {
                    break;
                }
                // В режиме «только просмотр» ввод на удалённый ПК не уходит.
                if ctx_in.view_only.load(Ordering::SeqCst)
                    && !matches!(msg, Message::ControlRequest { .. } | Message::ClipboardText { .. })
                {
                    continue;
                }
                if writer_in.lock().await.send(&msg).await.is_err() {
                    break;
                }
            }
        });
    }
    // Поддержание соединения.
    {
        let ctx_ping = ctx.clone();
        let writer_ping = writer.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                if ctx_ping.session_kill.load(Ordering::SeqCst) {
                    break;
                }
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                if writer_ping
                    .lock()
                    .await
                    .send(&Message::Ping { ts })
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
    }

    let mut reason = "соединение закрыто".to_string();
    loop {
        if ctx.session_kill.load(Ordering::SeqCst) {
            let _ = writer
                .lock()
                .await
                .send(&Message::Disconnect { reason: 0 })
                .await;
            reason = "отключено пользователем".to_string();
            break;
        }
        let msg = match reader.recv().await {
            Ok(m) => m,
            Err(e) if e.is_ignorable() => continue,
            Err(e) => {
                reason = format!("соединение прервано: {e}");
                break;
            }
        };
        match msg {
            Message::PrintOffer { id, name, size } => {
                if !ctx.remote_allows(freodesk_core::permissions::PermissionSet::PRINT) {
                    ctx.log("Задание печати отклонено: удалённый ПК не разрешает печать".to_string());
                    continue;
                }
                files::mark_print(id, &name);
                ctx.log(format!(
                    "Удалённый ПК печатает документ «{name}» ({} Б) — выбирайте принтер",
                    size
                ));
            }
            Message::Permissions { profile } => {
                ctx.set_remote(profile);
                audit::record(
                    freodesk_core::audit::AuditRecord::new(
                        freodesk_core::audit::AuditEvent::PermissionChange,
                        audit::session(),
                        "удалённый ПК",
                    )
                    .with_detail("profile", profile.label())
                    .with_detail("allowed", profile.permissions.describe()),
                );
                ctx.log(format!(
                    "Удалённый ПК назначил права: {} ({})",
                    profile.label(),
                    profile.permissions.describe()
                ));
                if !profile.allows(freodesk_core::permissions::PermissionSet::CONTROL_INPUT) {
                    ctx.view_only.store(true, std::sync::atomic::Ordering::SeqCst);
                    ctx.log(
                        "Управление недоступно по профилю прав: сессия идёт в режиме просмотра"
                            .to_string(),
                    );
                }
                if !profile.allows(freodesk_core::permissions::PermissionSet::VIEW_SCREEN) {
                    ctx.log("Удалённый ПК не разрешает просмотр экрана".to_string());
                }
            }
            Message::VideoFrame {
                seq,
                width,
                height,
                cursor_x,
                cursor_y,
                cursor_shape,
                jpeg,
            } => {
                let frame = FrameData {
                    seq,
                    width,
                    height,
                    cursor: (cursor_x, cursor_y, cursor_shape),
                    jpeg,
                };
                if let Ok(mut g) = ctx.last_frame.lock() {
                    *g = Some(frame.clone());
                }
                ctx.emit(UiEvent::Frame(frame));
            }
            Message::FileStart { id, name, size } => files::begin(&ctx, id, &name, size),
            Message::FileChunk { id, data } => files::write(id, &data),
            Message::FileEnd { id } => files::finish(&ctx, id),
            Message::FileCancel { id, .. } => files::cancel(&ctx, id),
            Message::AudioFrame {
                sample_rate,
                channels,
                pcm,
                ..
            } => {
                if let Some(player) = playback.as_ref() {
                    player.push(crate::audio::AudioChunk {
                        sample_rate,
                        channels,
                        pcm,
                    });
                }
            }
            Message::ClipboardText { text } => {
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    let _ = cb.set_text(text);
                }
                ctx.log("Буфер обмена обновлён с удалённого компьютера");
            }
            Message::OwnerTakeover { .. } => {
                ctx.remote_active.store(false, Ordering::SeqCst);
                ctx.status("Владелец удалённого ПК взял управление");
                ctx.emit(UiEvent::Control {
                    remote_active: false,
                    input_allowed: true,
                });
            }
            Message::ControlState {
                owner_is_local,
                input_allowed,
            } => {
                if owner_is_local && !input_allowed {
                    ctx.status("Ввод на удалённом ПК заблокирован владельцем");
                }
            }
            Message::InputToggle { allowed } => {
                if allowed {
                    ctx.status("");
                } else {
                    ctx.status("Владелец ПК заблокировал ввод");
                }
            }
            Message::Disconnect { .. } => {
                reason = "удалённый компьютер завершил сессию".to_string();
                break;
            }
            Message::Ping { ts } => {
                let _ = writer.lock().await.send(&Message::Pong { ts }).await;
            }
            _ => {}
        }
    }

    if let Ok(mut g) = ctx.input_tx.lock() {
        *g = None;
    }
    ctx.session_active.store(false, Ordering::SeqCst);
    ctx.remote_active.store(false, Ordering::SeqCst);
    ctx.view_only.store(false, Ordering::SeqCst);
    ctx.status("");
    audit::record(
        freodesk_core::audit::AuditRecord::new(
            freodesk_core::audit::AuditEvent::SessionEnd,
            audit::session(),
            "я (оператор)",
        )
        .with_detail("reason", reason.clone()),
    );
    audit::end_session();
    ctx.emit(UiEvent::SessionEnded {
        reason: reason.clone(),
    });
    ctx.log(format!("Сессия завершена: {reason}"));
}
