#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod globe;
mod i18n;
mod messages;
use i18n::{label, message};
mod startup;
mod tray;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use brewer_api::{
    BrewerApi, ConnectionRecord, CustomListKind, Location, Phase, RoutingMode, Rule, RuleAction,
    Settings, Snapshot, TelemetrySnapshot,
};
use brewer_core::ConnectionMode;
use globe::{GlobeArc, GlobeMarker, GlobeRenderer};
use slint::{
    CloseRequestResponse, Color, ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer,
    SharedString, Timer, TimerMode, VecModel, Weak,
};
use tray::TrayAction;
use uuid::Uuid;

slint::include_modules!();

const GLOBE_SIZE: u32 = 420;

const MARKER_COLORS: [[u8; 3]; 6] = [
    [255, 102, 0],
    [240, 189, 123],
    [120, 181, 255],
    [181, 161, 255],
    [250, 143, 168],
    [84, 227, 181],
];

#[derive(Default)]
struct UiCache {
    snapshot: Option<Snapshot>,
    telemetry: TelemetrySnapshot,
    profile_filter: String,
    inspector_filter: String,
    testing_profile_id: Option<String>,
    selectable_ids: Vec<Option<String>>,
    editor_selected_lists: Vec<String>,
    pulse_phase: f32,
    user_dragged_globe: bool,
    auto_framed_globe: bool,
    list_region_filter: i32,
}

struct GlobeScene {
    origin: Option<(f32, f32)>,
    markers: Vec<GlobeMarker>,
    arcs: Vec<GlobeArc>,
    active_nodes: Vec<UiActiveNode>,
    route_summary: String,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("BREWER-E error: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    #[cfg(debug_assertions)]
    if std::env::args().nth(1).as_deref() == Some("--design-preview") {
        return preview::capture();
    }
    let single_instance = match startup::acquire_single_instance() {
        Some(guard) => guard,
        None => return Ok(()),
    };

    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("brewer-worker")
            .enable_all()
            .build()?,
    );

    let data_dir = startup::app_data_dir()?;
    let api = Arc::new(BrewerApi::new(data_dir)?);
    {
        let _enter = rt.enter();
        api.spawn_background_monitors();
    }

    let window = AppWindow::new()?;
    let locale_path =
        dirs::data_local_dir().map(|p| p.join("systems.skyfall.brewer-e").join("language"));
    let locale = locale_path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    i18n::select(if locale.trim() == "en" { "en" } else { "ru" })?;
    if let Ok((rgba, w, h)) = tray::decode_logo_rgba() {
        let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
        buf.make_mut_bytes().copy_from_slice(&rgba);
        window.set_brand_logo(Image::from_rgba8(buf));
    }

    let cache = Arc::new(Mutex::new(UiCache::default()));
    let globe_renderer = Arc::new(Mutex::new(GlobeRenderer::new()));
    let win_weak = window.as_weak();

    // Wake hidden tray window when user launches BREWER-E.exe a second time.
    {
        let w = win_weak.clone();
        single_instance.spawn_wakeup_listener(move || {
            let w2 = w.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(app) = w2.upgrade() {
                    app.window().set_minimized(false);
                    let _ = app.show();
                }
            });
        });
    }

    // Hide cleanly to tray when clicking the window X button.
    window
        .window()
        .on_close_requested(|| CloseRequestResponse::HideWindow);

    // Install native Windows tray icon.
    let tray_handle = {
        let w = win_weak.clone();
        let api_tray = Arc::clone(&api);
        let rt_tray = Arc::clone(&rt);
        let cache_tray = Arc::clone(&cache);
        let globe_tray = Arc::clone(&globe_renderer);
        tray::install(move |action| {
            let w2 = w.clone();
            let api2 = Arc::clone(&api_tray);
            let rt2 = Arc::clone(&rt_tray);
            let cache2 = Arc::clone(&cache_tray);
            let globe2 = Arc::clone(&globe_tray);
            let _ = slint::invoke_from_event_loop(move || match action {
                TrayAction::Open => {
                    if let Some(app) = w2.upgrade() {
                        app.window().set_minimized(false);
                        let _ = app.show();
                    }
                }
                TrayAction::Connect => {
                    let api3 = Arc::clone(&api2);
                    let w3 = w2.clone();
                    let cache3 = Arc::clone(&cache2);
                    let globe3 = Arc::clone(&globe2);
                    rt2.spawn(async move {
                        let res = api3.connect().await;
                        push_snapshot(
                            w3.clone(),
                            Arc::clone(&api3),
                            Arc::clone(&cache3),
                            Arc::clone(&globe3),
                            res.err().map(|e| format!("{e:#}")),
                        );
                        api3.auto_locate_active().await;
                        push_snapshot(w3, api3, cache3, globe3, None);
                    });
                }
                TrayAction::Disconnect => {
                    let api3 = Arc::clone(&api2);
                    let w3 = w2.clone();
                    let cache3 = Arc::clone(&cache2);
                    let globe3 = Arc::clone(&globe2);
                    rt2.spawn(async move {
                        let res = api3.disconnect().await;
                        push_snapshot(
                            w3,
                            api3,
                            cache3,
                            globe3,
                            res.err().map(|e| format!("{e:#}")),
                        );
                    });
                }
                TrayAction::Quit => {
                    let api3 = Arc::clone(&api2);
                    rt2.block_on(async move {
                        api3.shutdown().await;
                    });
                    let _ = slint::quit_event_loop();
                }
            });
        })?
    };

    tray_handle.relabel();
    {
        let weak = window.as_weak();
        let cache = cache.clone();
        let renderer = globe_renderer.clone();
        window.on_choose_language(move |lang| {
            let Some(app) = weak.upgrade() else { return };
            if i18n::select(lang.as_str()).is_err() {
                return;
            }
            tray_handle.relabel();
            app.set_notice_text(SharedString::new());
            if let Some(path) = &locale_path {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Err(e) = std::fs::write(path, lang.as_str()) {
                    app.set_notice_is_error(true);
                    app.set_notice_text(message(format!("Ошибка записи файла: {e}")));
                }
            }
            let draft = (
                app.get_draft_port(),
                app.get_draft_bypass_lan(),
                app.get_draft_system_proxy(),
                app.get_draft_autostart(),
                app.get_draft_auto_connect(),
                app.get_draft_kill_switch(),
                app.get_draft_xray_enabled(),
            );
            apply_snapshot(&app, &cache, &renderer);
            app.set_draft_port(draft.0);
            app.set_draft_bypass_lan(draft.1);
            app.set_draft_system_proxy(draft.2);
            app.set_draft_autostart(draft.3);
            app.set_draft_auto_connect(draft.4);
            app.set_draft_kill_switch(draft.5);
            app.set_draft_xray_enabled(draft.6);
            app.invoke_refresh_logs();
        });
    }

    // Wire all UI callbacks.
    wire_callbacks(&window, &api, &rt, &cache, &globe_renderer);

    // Watch runtime status changes from BrewerApi.
    {
        let api_watch = Arc::clone(&api);
        let w = win_weak.clone();
        let cache_w = Arc::clone(&cache);
        let globe_w = Arc::clone(&globe_renderer);
        let started_minimized = startup::starts_minimized();
        rt.spawn(async move {
            api_watch.probe_daemon().await;
            push_snapshot(
                w.clone(),
                Arc::clone(&api_watch),
                Arc::clone(&cache_w),
                Arc::clone(&globe_w),
                None,
            );

            // First-run daemon setup prompt (only when interactive and daemon isn't active yet).
            if let Ok(snap) = api_watch.snapshot() {
                if !started_minimized
                    && !snap.daemon_available
                    && snap.daemon_binary_found
                    && !snap.settings.daemon_prompt_dismissed
                {
                    let w_modal = w.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(app) = w_modal.upgrade()
                            && app.get_modal() == 0
                        {
                            app.set_modal(5);
                        }
                    });
                }

                // Auto-locate configured routes in background if user already granted consent.
                if snap.settings.share_origin_location {
                    let api_loc = Arc::clone(&api_watch);
                    let w_loc = w.clone();
                    let c_loc = Arc::clone(&cache_w);
                    let g_loc = Arc::clone(&globe_w);
                    tokio::spawn(async move {
                        api_loc.auto_locate_active().await;
                        push_snapshot(w_loc, api_loc, c_loc, g_loc, None);
                    });
                }

                // Auto-connect on launch if enabled in settings.
                if snap.settings.auto_connect && snap.status.phase == Phase::Disconnected {
                    let res = api_watch.connect().await;
                    push_snapshot(
                        w.clone(),
                        Arc::clone(&api_watch),
                        Arc::clone(&cache_w),
                        Arc::clone(&globe_w),
                        res.err().map(|e| format!("{e:#}")),
                    );
                }
            }

            api_watch
                .watch_status(|_| {
                    push_snapshot(
                        w.clone(),
                        Arc::clone(&api_watch),
                        Arc::clone(&cache_w),
                        Arc::clone(&globe_w),
                        None,
                    );
                })
                .await;
        });
    }

    // Route pulse at ~15 FPS. Skip rendering when hidden, disconnected or off the globe tab.
    let pulse_timer = Timer::default();
    {
        let w = win_weak.clone();
        let cache_p = Arc::clone(&cache);
        let globe_p = Arc::clone(&globe_renderer);
        pulse_timer.start(TimerMode::Repeated, Duration::from_millis(66), move || {
            let Some(app) = w.upgrade() else { return };
            if !app.window().is_visible() || app.get_active_page() != 0 || !app.get_connected() {
                return;
            }
            let (scene_opt, phase) = {
                let mut c = cache_p.lock().unwrap_or_else(|e| e.into_inner());
                let Some(snap) = &c.snapshot else { return };
                let scene = build_globe_scene(snap);
                if scene.arcs.is_empty() && scene.markers.is_empty() && scene.origin.is_none() {
                    return;
                }
                c.pulse_phase = (c.pulse_phase + 0.020).rem_euclid(1.0);
                (Some(scene), c.pulse_phase)
            };
            if let Some(scene) = scene_opt {
                let mut renderer = globe_p.lock().unwrap_or_else(|e| e.into_inner());
                app.set_globe_image(renderer.render(
                    GLOBE_SIZE,
                    scene.origin,
                    &scene.markers,
                    &scene.arcs,
                    phase,
                ));
            }
        });
    }

    // 1-second live telemetry & connection inspector timer (only polls Clash API when connected).
    let telemetry_timer = Timer::default();
    {
        let w = win_weak.clone();
        let api_t = Arc::clone(&api);
        let rt_t = Arc::clone(&rt);
        let cache_t = Arc::clone(&cache);
        telemetry_timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
            let Some(app) = w.upgrade() else { return };
            if !app.get_connected() || !app.window().is_visible() {
                return;
            }
            let api2 = Arc::clone(&api_t);
            let w2 = w.clone();
            let cache2 = Arc::clone(&cache_t);
            rt_t.spawn(async move {
                if let Ok(tel) = api2.telemetry().await {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(app) = w2.upgrade() {
                            let filter = {
                                let mut c = cache2.lock().unwrap_or_else(|e| e.into_inner());
                                c.telemetry = tel.clone();
                                c.inspector_filter.clone()
                            };
                            apply_telemetry(&app, &tel, &filter);
                        }
                    });
                }
            });
        });
    }

    // Initial synchronous snapshot & globe render.
    if let Ok(snap) = api.snapshot() {
        {
            let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
            c.snapshot = Some(snap);
        }
        apply_snapshot(&window, &cache, &globe_renderer);
    }

    if !startup::starts_minimized() {
        window.show()?;
    }

    slint::run_event_loop_until_quit()?;
    drop(single_instance);
    rt.block_on(async {
        api.shutdown().await;
    });
    Ok(())
}

fn wire_callbacks(
    window: &AppWindow,
    api: &Arc<BrewerApi>,
    rt: &Arc<tokio::runtime::Runtime>,
    cache: &Arc<Mutex<UiCache>>,
    globe: &Arc<Mutex<GlobeRenderer>>,
) {
    let w = window.as_weak();

    // Minimize window to taskbar & minimize to tray
    {
        let w = w.clone();
        window.on_minimize_window(move || {
            if let Some(app) = w.upgrade() {
                app.window().set_minimized(true);
            }
        });
    }
    {
        let w = w.clone();
        window.on_minimize_to_tray(move || {
            if let Some(app) = w.upgrade() {
                let _ = app.hide();
            }
        });
    }

    // Main routing logic (ON/OFF + Whitelist/Blacklist) & Main screen list activation
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_set_routing_logic(move |enabled, mode_idx| {
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let mode = if mode_idx == 1 {
                RoutingMode::Blacklist
            } else {
                RoutingMode::Whitelist
            };
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.set_routing_logic(enabled, mode).await;
                push_snapshot(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    res.err().map(|e| format!("{e:#}")),
                );
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_toggle_active_list(move |list_id, active| {
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let id = list_id.to_string();
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.toggle_active_list(&id, active).await;
                push_snapshot(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    res.err().map(|e| format!("{e:#}")),
                );
            });
        });
    }
    {
        let w = w.clone();
        let cache = Arc::clone(cache);
        let g = Arc::clone(globe);
        window.on_filter_main_lists(move |region_idx| {
            {
                let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
                c.list_region_filter = region_idx;
            }
            if let Some(app) = w.upgrade() {
                apply_snapshot(&app, &cache, &g);
            }
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_test_selected_profile(move || {
            let Some(app) = w.upgrade() else { return };
            let idx = app.get_selected_default_index();
            let Some(pid) = cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .selectable_ids
                .get(idx as usize)
                .cloned()
                .flatten()
            else {
                return;
            };
            {
                let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
                c.testing_profile_id = Some(pid.clone());
            }
            app.set_busy(true);
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.test_profile(&pid).await;
                {
                    let mut c = cache2.lock().unwrap_or_else(|e| e.into_inner());
                    c.testing_profile_id = None;
                }
                push_snapshot(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    res.err().map(|e| format!("{e:#}")),
                );
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let cache = Arc::clone(cache);
        let g = Arc::clone(globe);
        window.on_sort_profiles_by_speed(move || {
            let Some(app) = w.upgrade() else { return };
            match api.sort_profiles_by_speed() {
                Ok(()) => {
                    if let Ok(snap) = api.snapshot() {
                        cache.lock().unwrap_or_else(|e| e.into_inner()).snapshot = Some(snap);
                        apply_snapshot(&app, &cache, &g);
                    }
                }
                Err(e) => {
                    app.set_notice_is_error(true);
                    app.set_notice_text(message(format!("{e:#}")));
                }
            }
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_select_fastest_profile(move || {
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                match api2.select_fastest_profile().await {
                    Ok(Some(_)) => push_snapshot_with_notice(
                        w2,
                        api2,
                        cache2,
                        globe2,
                        "Выбран самый быстрый сервер.".into(),
                        false,
                    ),
                    Ok(None) => push_snapshot_with_notice(
                        w2,
                        api2,
                        cache2,
                        globe2,
                        "Сначала запустите «Проверить все» для замера скорости.".into(),
                        true,
                    ),
                    Err(e) => push_snapshot(w2, api2, cache2, globe2, Some(format!("{e:#}"))),
                }
            });
        });
    }

    // Globe interactions (drag to rotate, double-click to reset/re-frame, click pill to focus)
    {
        let w = w.clone();
        let g = Arc::clone(globe);
        let c = Arc::clone(cache);
        window.on_globe_drag(move |dx, dy| {
            {
                let mut ui = c.lock().unwrap_or_else(|e| e.into_inner());
                ui.user_dragged_globe = true;
            }
            {
                let mut renderer = g.lock().unwrap_or_else(|e| e.into_inner());
                renderer.rotate(dx * 0.009, dy * 0.009);
            }
            if let Some(app) = w.upgrade() {
                render_globe_into(&app, &c, &g);
            }
        });
    }
    {
        let w = w.clone();
        let g = Arc::clone(globe);
        let c = Arc::clone(cache);
        window.on_globe_reset(move || {
            let pts = {
                let mut ui = c.lock().unwrap_or_else(|e| e.into_inner());
                ui.user_dragged_globe = false;
                ui.snapshot
                    .as_ref()
                    .map(|s| scene_focus_points(&build_globe_scene(s)))
                    .unwrap_or_default()
            };
            {
                let mut renderer = g.lock().unwrap_or_else(|e| e.into_inner());
                renderer.reset();
                if !pts.is_empty() {
                    renderer.focus_points(&pts);
                }
            }
            if let Some(app) = w.upgrade() {
                render_globe_into(&app, &c, &g);
            }
        });
    }
    {
        let w = w.clone();
        let g = Arc::clone(globe);
        let c = Arc::clone(cache);
        window.on_globe_focus(move |lat, lon| {
            {
                let mut ui = c.lock().unwrap_or_else(|e| e.into_inner());
                ui.user_dragged_globe = true;
            }
            {
                let mut renderer = g.lock().unwrap_or_else(|e| e.into_inner());
                renderer.focus(lat as f64, lon as f64);
            }
            if let Some(app) = w.upgrade() {
                render_globe_into(&app, &c, &g);
            }
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_set_origin_sharing(move |enabled| {
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            if enabled {
                let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
                c.user_dragged_globe = false;
                c.auto_framed_globe = false;
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                match api2.set_origin_sharing(enabled).await {
                    Ok(Some(msg)) => {
                        push_snapshot_with_notice(w2, api2, cache2, globe2, msg, false)
                    }
                    Ok(None) => push_snapshot(w2, api2, cache2, globe2, None),
                    Err(e) => push_snapshot(w2, api2, cache2, globe2, Some(format!("{e:#}"))),
                }
            });
        });
    }

    // Toggle connection
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_toggle_connection(move || {
            let Some(app) = w.upgrade() else { return };
            let connected = app.get_connected();
            app.set_busy(true);
            app.set_notice_text(SharedString::new());
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = if connected {
                    api2.disconnect().await
                } else {
                    api2.connect().await
                };
                let ok_connected = !connected && res.is_ok();
                push_snapshot(
                    w2.clone(),
                    Arc::clone(&api2),
                    Arc::clone(&cache2),
                    Arc::clone(&globe2),
                    res.err().map(|e| format!("{e:#}")),
                );
                if ok_connected {
                    api2.auto_locate_active().await;
                    push_snapshot(w2, api2, cache2, globe2, None);
                }
            });
        });
    }

    // Switch mode (Proxy / TUN) with 1-click apply
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_set_mode(move |tun| {
            let Some(app) = w.upgrade() else { return };
            let Some(mut settings) = current_settings(&cache) else {
                return;
            };
            let target = if tun {
                ConnectionMode::Tun
            } else {
                ConnectionMode::Proxy
            };
            if settings.mode == target {
                return;
            }
            settings.mode = target;
            app.set_busy(true);
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.update_settings_and_apply(settings).await;
                push_snapshot(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    res.err().map(|e| format!("{e:#}")),
                );
            });
        });
    }

    // Hot-switch default profile on the fly!
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_select_default_profile(move |index| {
            let Some(app) = w.upgrade() else { return };
            let profile_id = {
                let c = cache.lock().unwrap_or_else(|e| e.into_inner());
                c.selectable_ids.get(index as usize).cloned().flatten()
            };
            app.set_busy(true);
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.hot_switch_profile(profile_id).await;
                push_snapshot(
                    w2.clone(),
                    Arc::clone(&api2),
                    Arc::clone(&cache2),
                    Arc::clone(&globe2),
                    res.err().map(|e| format!("{e:#}")),
                );
                api2.auto_locate_active().await;
                push_snapshot(w2, api2, cache2, globe2, None);
            });
        });
    }

    // Disarm kill-switch
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_disarm_kill_switch(move || {
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.disarm_kill_switch().await;
                push_snapshot(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    res.err().map(|e| format!("{e:#}")),
                );
            });
        });
    }

    // Daemon setup (service + autostart minimized in tray), install, dismiss, uninstall, elevation
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_setup_daemon_autostart(move || {
            if let Some(app) = w.upgrade() {
                app.set_modal(0);
                app.set_busy(true);
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.setup_daemon_autostart().await;
                let msg = match &res {
                    Ok(()) => "Служба Windows установлена, автозапуск в трее (выключенный режим) настроен.".into(),
                    Err(e) => format!("{e:#}"),
                };
                push_snapshot_with_notice(w2, api2, cache2, globe2, msg, res.is_err());
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_dismiss_daemon_prompt(move || {
            let _ = api.dismiss_daemon_prompt();
            if let Some(app) = w.upgrade() {
                app.set_modal(0);
                if let Ok(snap) = api.snapshot() {
                    cache.lock().unwrap_or_else(|e| e.into_inner()).snapshot = Some(snap);
                    apply_snapshot(&app, &cache, &globe);
                }
            }
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_install_daemon(move || {
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.install_daemon().await;
                let msg = match &res {
                    Ok(()) => "Служба Windows BREWER-E установлена и запущена.".into(),
                    Err(e) => format!("{e:#}"),
                };
                push_snapshot_with_notice(w2, api2, cache2, globe2, msg, res.is_err());
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_uninstall_daemon(move || {
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.uninstall_daemon().await;
                push_snapshot_with_notice(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    match &res {
                        Ok(()) => "Служба Windows BREWER-E удалена.".into(),
                        Err(e) => format!("{e:#}"),
                    },
                    res.is_err(),
                );
            });
        });
    }
    {
        let w = w.clone();
        window.on_request_elevation(move || {
            if let Err(err) = startup::request_elevation() {
                if let Some(app) = w.upgrade() {
                    app.set_notice_is_error(true);
                    app.set_notice_text(message(format!("{err:#}")));
                }
            } else {
                let _ = slint::quit_event_loop();
            }
        });
    }

    // Profiles: import, filter, test, test all, cancel, remove, location, subscriptions
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_submit_import(move |input| {
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            let input_str = input.to_string();
            rt.spawn(async move {
                match api2.import_profiles(&input_str).await {
                    Ok(res) => {
                        let is_err = res.added == 0 && !res.errors.is_empty();
                        let msg = if is_err {
                            res.errors.join("; ")
                        } else if res.added > 0 {
                            format!("Добавлено профилей: {}", res.added)
                        } else {
                            "Новых профилей не найдено.".into()
                        };
                        let w3 = w2.clone();
                        if !is_err {
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(app) = w3.upgrade() {
                                    app.set_modal(0);
                                    app.set_active_page(2);
                                }
                            });
                        }
                        push_snapshot_with_notice(
                            w2.clone(),
                            Arc::clone(&api2),
                            Arc::clone(&cache2),
                            Arc::clone(&globe2),
                            msg,
                            is_err,
                        );
                        if res.added > 0 {
                            api2.auto_locate_active().await;
                            push_snapshot(w2, api2, cache2, globe2, None);
                        }
                    }
                    Err(e) => push_snapshot(w2, api2, cache2, globe2, Some(format!("{e:#}"))),
                }
            });
        });
    }
    {
        let w = w.clone();
        let cache = Arc::clone(cache);
        let g = Arc::clone(globe);
        window.on_filter_profiles(move |query| {
            {
                let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
                c.profile_filter = query.to_string();
            }
            if let Some(app) = w.upgrade() {
                apply_snapshot(&app, &cache, &g);
            }
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_test_profile(move |profile_id| {
            let pid = profile_id.to_string();
            {
                let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
                c.testing_profile_id = Some(pid.clone());
            }
            push_snapshot(
                w.clone(),
                Arc::clone(&api),
                Arc::clone(&cache),
                Arc::clone(&globe),
                None,
            );
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.test_profile(&pid).await;
                {
                    let mut c = cache2.lock().unwrap_or_else(|e| e.into_inner());
                    c.testing_profile_id = None;
                }
                push_snapshot(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    res.err().map(|e| format!("{e:#}")),
                );
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_test_all_profiles(move || {
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.test_all_profiles().await;
                push_snapshot(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    res.err().map(|e| format!("{e:#}")),
                );
            });
        });
    }
    {
        let api = Arc::clone(api);
        window.on_cancel_tests(move || {
            api.cancel_profile_tests();
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_remove_profile(move |id| {
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            let pid = id.to_string();
            rt.spawn(async move {
                let res = api2.remove_profile(&pid).await;
                push_snapshot(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    res.err().map(|e| format!("{e:#}")),
                );
            });
        });
    }
    {
        let w = w.clone();
        let cache = Arc::clone(cache);
        window.on_open_location_editor(move |id| {
            let Some(app) = w.upgrade() else { return };
            let c = cache.lock().unwrap_or_else(|e| e.into_inner());
            let Some(snap) = &c.snapshot else { return };
            let Some(p) = snap.profiles.iter().find(|p| p.id == id.as_str()) else {
                return;
            };
            app.set_edit_loc_profile_id(SharedString::from(&p.id));
            app.set_edit_loc_title(SharedString::from(&p.name));
            if let Some(loc) = &p.location {
                app.set_edit_loc_label(SharedString::from(&loc.label));
                app.set_edit_loc_lat(SharedString::from(format!("{:.4}", loc.latitude)));
                app.set_edit_loc_lon(SharedString::from(format!("{:.4}", loc.longitude)));
            } else {
                app.set_edit_loc_label(SharedString::new());
                app.set_edit_loc_lat(SharedString::new());
                app.set_edit_loc_lon(SharedString::new());
            }
            app.set_modal(4);
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_locate_profile_ip(move || {
            let Some(app) = w.upgrade() else { return };
            let pid = app.get_edit_loc_profile_id().to_string();
            app.set_busy(true);
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                match api2.locate_profile(&pid).await {
                    Ok(loc) => {
                        let w3 = w2.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(app) = w3.upgrade() {
                                app.set_edit_loc_label(SharedString::from(&loc.label));
                                app.set_edit_loc_lat(SharedString::from(format!(
                                    "{:.4}",
                                    loc.latitude
                                )));
                                app.set_edit_loc_lon(SharedString::from(format!(
                                    "{:.4}",
                                    loc.longitude
                                )));
                            }
                        });
                        push_snapshot(w2, api2, cache2, globe2, None);
                    }
                    Err(e) => push_snapshot(w2, api2, cache2, globe2, Some(format!("{e:#}"))),
                }
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let cache = Arc::clone(cache);
        let g = Arc::clone(globe);
        window.on_save_location(move |keep| {
            let Some(app) = w.upgrade() else { return };
            let pid = app.get_edit_loc_profile_id().to_string();
            let location = if keep {
                let lat: f64 = match app.get_edit_loc_lat().trim().parse() {
                    Ok(v) => v,
                    Err(_) => {
                        app.set_notice_is_error(true);
                        app.set_notice_text(message("Некорректная широта"));
                        return;
                    }
                };
                let lon: f64 = match app.get_edit_loc_lon().trim().parse() {
                    Ok(v) => v,
                    Err(_) => {
                        app.set_notice_is_error(true);
                        app.set_notice_text(message("Некорректная долгота"));
                        return;
                    }
                };
                let label = app.get_edit_loc_label().trim().to_owned();
                Some(Location {
                    latitude: lat,
                    longitude: lon,
                    label: if label.is_empty() {
                        app.get_edit_loc_title().to_string()
                    } else {
                        label
                    },
                })
            } else {
                None
            };
            match api.set_profile_location(&pid, location) {
                Ok(()) => {
                    app.set_modal(0);
                    if let Ok(snap) = api.snapshot() {
                        cache.lock().unwrap_or_else(|e| e.into_inner()).snapshot = Some(snap);
                        apply_snapshot(&app, &cache, &g);
                    }
                }
                Err(e) => {
                    app.set_notice_is_error(true);
                    app.set_notice_text(message(format!("{e:#}")));
                }
            }
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_refresh_subscription(move |sub_id| {
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            let id = sub_id.to_string();
            rt.spawn(async move {
                match api2.refresh_subscription(&id).await {
                    Ok(res) => push_snapshot_with_notice(
                        w2,
                        api2,
                        cache2,
                        globe2,
                        format!("Подписка обновлена (новых: {}).", res.added),
                        false,
                    ),
                    Err(e) => push_snapshot(w2, api2, cache2, globe2, Some(format!("{e:#}"))),
                }
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let cache = Arc::clone(cache);
        let g = Arc::clone(globe);
        window.on_remove_subscription(move |sub_id| {
            let Some(app) = w.upgrade() else { return };
            match api.remove_subscription(sub_id.as_str()) {
                Ok(()) => {
                    if let Ok(snap) = api.snapshot() {
                        cache.lock().unwrap_or_else(|e| e.into_inner()).snapshot = Some(snap);
                        apply_snapshot(&app, &cache, &g);
                    }
                }
                Err(e) => {
                    app.set_notice_is_error(true);
                    app.set_notice_text(message(format!("{e:#}")));
                }
            }
        });
    }

    // Domain lists & Custom URL lists
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_download_domain_list(move |list_id| {
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            let id = list_id.to_string();
            rt.spawn(async move {
                let res = api2.download_domain_list(&id).await;
                let msg = match &res {
                    Ok(()) => "Список загружен и подготовлен.".to_owned(),
                    Err(e) => format!("{e:#}"),
                };
                push_snapshot_with_notice(w2, api2, cache2, globe2, msg, res.is_err());
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_refresh_all_lists(move || {
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                match api2.refresh_all_domain_lists().await {
                    Ok(count) => push_snapshot_with_notice(
                        w2,
                        api2,
                        cache2,
                        globe2,
                        format!("Обновлено списков: {count}."),
                        false,
                    ),
                    Err(e) => push_snapshot(w2, api2, cache2, globe2, Some(format!("{e:#}"))),
                }
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_submit_custom_list(move || {
            let Some(app) = w.upgrade() else { return };
            let name = app.get_custom_list_name().to_string();
            let url = app.get_custom_list_url().to_string();
            let kind = if app.get_custom_list_kind() == 1 {
                CustomListKind::Ips
            } else {
                CustomListKind::Domains
            };
            app.set_busy(true);
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                match api2.add_custom_list(name, url, kind).await {
                    Ok(item) => {
                        let w3 = w2.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(app) = w3.upgrade() {
                                app.set_modal(0);
                            }
                        });
                        push_snapshot_with_notice(
                            w2,
                            api2,
                            cache2,
                            globe2,
                            format!("Список «{}» загружен.", item.name),
                            false,
                        );
                    }
                    Err(e) => push_snapshot(w2, api2, cache2, globe2, Some(format!("{e:#}"))),
                }
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_remove_custom_list(move |id| {
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            let id = id.to_string();
            rt.spawn(async move {
                let res = api2.remove_custom_list(&id).await;
                push_snapshot(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    res.err().map(|e| format!("{e:#}")),
                );
            });
        });
    }
    {
        let w = w.clone();
        let cache = Arc::clone(cache);
        let g = Arc::clone(globe);
        window.on_add_list_to_bypass(move |list_id, list_name| {
            let Some(app) = w.upgrade() else { return };
            app.set_edit_rule_id(SharedString::new());
            app.set_edit_rule_name(list_name);
            app.set_edit_rule_domains(SharedString::new());
            app.set_edit_rule_processes(SharedString::new());
            app.set_edit_rule_action(1); // Direct
            app.set_edit_rule_profile_index(0);
            {
                let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
                c.editor_selected_lists = vec![list_id.to_string()];
            }
            apply_snapshot(&app, &cache, &g);
            app.set_modal(3);
        });
    }

    {
        let (w, api, rt, cache, globe) = (
            w.clone(),
            api.clone(),
            rt.clone(),
            cache.clone(),
            globe.clone(),
        );
        window.on_add_preset(move |key| {
            let Some(app) = w.upgrade() else { return };
            app.set_busy(true);
            let (w, api, cache, globe) = (w.clone(), api.clone(), cache.clone(), globe.clone());
            rt.spawn(async move {
                let error = api
                    .add_preset(key.as_str())
                    .await
                    .err()
                    .map(|e| format!("{e:#}"));
                push_snapshot(w, api, cache, globe, error);
            });
        });
    }

    // Rule Editor & Rule Management (all apply in 1 click!)
    {
        let w = w.clone();
        let cache = Arc::clone(cache);
        let g = Arc::clone(globe);
        window.on_open_rule_editor(move |rule_id| {
            let Some(app) = w.upgrade() else { return };
            let existing = {
                let c = cache.lock().unwrap_or_else(|e| e.into_inner());
                c.snapshot
                    .as_ref()
                    .and_then(|s| s.rules.iter().find(|r| r.id == rule_id.as_str()).cloned())
            };
            if let Some(rule) = existing {
                app.set_edit_rule_id(SharedString::from(&rule.id));
                app.set_edit_rule_name(SharedString::from(&rule.name));
                app.set_edit_rule_domains(SharedString::from(rule.domains.join("\n")));
                app.set_edit_rule_processes(SharedString::from(rule.processes.join("\n")));
                let action_idx = match rule.action {
                    RuleAction::Profile | RuleAction::Chain => 0,
                    RuleAction::Direct => 1,
                    RuleAction::Block => 2,
                };
                app.set_edit_rule_action(action_idx);
                let prof_idx = {
                    let c = cache.lock().unwrap_or_else(|e| e.into_inner());
                    c.selectable_ids
                        .iter()
                        .position(|id| id.as_deref() == rule.profile_id.as_deref())
                        .unwrap_or(0)
                };
                app.set_edit_rule_profile_index(prof_idx as i32);
                cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .editor_selected_lists = rule.domain_lists;
            } else {
                app.set_edit_rule_id(SharedString::new());
                app.set_edit_rule_name(SharedString::new());
                app.set_edit_rule_domains(SharedString::new());
                app.set_edit_rule_processes(SharedString::new());
                app.set_edit_rule_action(0);
                app.set_edit_rule_profile_index(0);
                cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .editor_selected_lists
                    .clear();
            }
            apply_snapshot(&app, &cache, &g);
            app.set_modal(3);
        });
    }
    {
        let cache = Arc::clone(cache);
        window.on_toggle_editor_list(move |idx, checked| {
            let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
            let list_id = c
                .snapshot
                .as_ref()
                .and_then(|s| s.domain_lists.get(idx as usize))
                .map(|l| l.id.clone());
            if let Some(id) = list_id {
                if checked {
                    if !c.editor_selected_lists.contains(&id) {
                        c.editor_selected_lists.push(id);
                    }
                } else {
                    c.editor_selected_lists.retain(|x| x != &id);
                }
            }
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_submit_rule(move || {
            let Some(app) = w.upgrade() else { return };
            let split = |s: SharedString| -> Vec<String> {
                s.lines()
                    .map(|l| l.trim().to_owned())
                    .filter(|l| !l.is_empty())
                    .collect()
            };
            let edit_id = app.get_edit_rule_id().to_string();
            let action_idx = app.get_edit_rule_action();
            let (action, profile_id) = match action_idx {
                1 => (RuleAction::Direct, None),
                2 => (RuleAction::Block, None),
                _ => {
                    let c = cache.lock().unwrap_or_else(|e| e.into_inner());
                    let pid = c
                        .selectable_ids
                        .get(app.get_edit_rule_profile_index() as usize)
                        .cloned()
                        .flatten();
                    (RuleAction::Profile, pid)
                }
            };
            let (mut rules, selected_lists) = {
                let c = cache.lock().unwrap_or_else(|e| e.into_inner());
                let rules = c
                    .snapshot
                    .as_ref()
                    .map(|s| s.rules.clone())
                    .unwrap_or_default();
                (rules, c.editor_selected_lists.clone())
            };
            let mut new_rule = Rule {
                id: if edit_id.is_empty() {
                    Uuid::new_v4().to_string()
                } else {
                    edit_id.clone()
                },
                name: app.get_edit_rule_name().trim().to_owned(),
                enabled: true,
                domains: split(app.get_edit_rule_domains()),
                processes: split(app.get_edit_rule_processes()),
                domain_lists: selected_lists,
                profile_id,
                action,
                chain_profile_ids: Vec::new(),
            };
            if let Some(pos) = rules.iter().position(|r| r.id == edit_id) {
                let previous = &rules[pos];
                new_rule.enabled = previous.enabled;
                if previous.action == RuleAction::Chain
                    && action == RuleAction::Profile
                    && new_rule.profile_id == previous.profile_id
                {
                    new_rule.action = RuleAction::Chain;
                    new_rule.chain_profile_ids = previous.chain_profile_ids.clone();
                }
                rules[pos] = new_rule;
            } else {
                rules.push(new_rule);
            }
            app.set_busy(true);
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                match api2.save_rules_and_apply(rules).await {
                    Ok(_) => {
                        let w3 = w2.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(app) = w3.upgrade() {
                                app.set_modal(0);
                            }
                        });
                        push_snapshot(w2, api2, cache2, globe2, None);
                    }
                    Err(e) => push_snapshot(w2, api2, cache2, globe2, Some(format!("{e:#}"))),
                }
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_toggle_rule_enabled(move |rule_id| {
            let mut rules = cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .snapshot
                .as_ref()
                .map(|s| s.rules.clone())
                .unwrap_or_default();
            if let Some(r) = rules.iter_mut().find(|r| r.id == rule_id.as_str()) {
                r.enabled = !r.enabled;
            }
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.save_rules_and_apply(rules).await;
                push_snapshot(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    res.err().map(|e| format!("{e:#}")),
                );
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_move_rule(move |idx, delta| {
            let mut rules = cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .snapshot
                .as_ref()
                .map(|s| s.rules.clone())
                .unwrap_or_default();
            let dst = idx + delta;
            if idx < 0 || dst < 0 || (idx as usize) >= rules.len() || (dst as usize) >= rules.len()
            {
                return;
            }
            rules.swap(idx as usize, dst as usize);
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.save_rules_and_apply(rules).await;
                push_snapshot(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    res.err().map(|e| format!("{e:#}")),
                );
            });
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_delete_rule(move |rule_id| {
            let mut rules = cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .snapshot
                .as_ref()
                .map(|s| s.rules.clone())
                .unwrap_or_default();
            rules.retain(|r| r.id != rule_id.as_str());
            if let Some(app) = w.upgrade() {
                app.set_busy(true);
            }
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.save_rules_and_apply(rules).await;
                push_snapshot(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    res.err().map(|e| format!("{e:#}")),
                );
            });
        });
    }

    // Inspector filter
    {
        let w = w.clone();
        let cache = Arc::clone(cache);
        window.on_filter_inspector(move |query| {
            let tel = {
                let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
                c.inspector_filter = query.to_string();
                c.telemetry.clone()
            };
            if let Some(app) = w.upgrade() {
                apply_telemetry(&app, &tel, query.as_str());
            }
        });
    }

    // Save Settings (1-click apply!)
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_save_settings(move || {
            let Some(app) = w.upgrade() else { return };
            let Some(mut settings) = current_settings(&cache) else {
                return;
            };
            let Ok(port) = app.get_draft_port().trim().parse::<u16>() else {
                app.set_notice_is_error(true);
                app.set_notice_text(message("Укажите корректный порт (1–65535)"));
                return;
            };
            settings.port = port;
            settings.bypass_lan = app.get_draft_bypass_lan();
            settings.system_proxy = app.get_draft_system_proxy();
            settings.autostart = app.get_draft_autostart();
            settings.auto_connect = app.get_draft_auto_connect();
            settings.kill_switch = app.get_draft_kill_switch();
            settings.xray_enabled = app.get_draft_xray_enabled();
            app.set_busy(true);
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.update_settings_and_apply(settings).await;
                push_snapshot_with_notice(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    match &res {
                        Ok(_) => "Настройки сохранены и применены.".into(),
                        Err(e) => format!("{e:#}"),
                    },
                    res.is_err(),
                );
            });
        });
    }

    // Encrypted Backup Export / Import (native Windows file dialog)
    {
        let w = w.clone();
        let api = Arc::clone(api);
        window.on_export_backup(move || {
            let Some(app) = w.upgrade() else { return };
            let pass = app.get_backup_passphrase().to_string();
            let bytes = match api.export_backup(&pass) {
                Ok(b) => b,
                Err(e) => {
                    app.set_notice_is_error(true);
                    app.set_notice_text(message(format!("{e:#}")));
                    return;
                }
            };
            if let Some(path) = rfd::FileDialog::new()
                .set_file_name("brewer-backup.brewer")
                .add_filter(label("Резервная копия BREWER-E"), &["brewer"])
                .save_file()
            {
                match std::fs::write(&path, bytes) {
                    Ok(()) => {
                        app.set_backup_passphrase(SharedString::new());
                        app.set_notice_is_error(false);
                        app.set_notice_text(message(format!(
                            "Резервная копия сохранена: {}",
                            path.display()
                        )));
                    }
                    Err(e) => {
                        app.set_notice_is_error(true);
                        app.set_notice_text(message(format!("Ошибка записи файла: {e}")));
                    }
                }
            }
        });
    }
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        let cache = Arc::clone(cache);
        let globe = Arc::clone(globe);
        window.on_import_backup(move || {
            let Some(app) = w.upgrade() else { return };
            let pass = app.get_backup_passphrase().to_string();
            let Some(path) = rfd::FileDialog::new()
                .add_filter(label("Резервная копия BREWER-E"), &["brewer"])
                .pick_file()
            else {
                return;
            };
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(e) => {
                    app.set_notice_is_error(true);
                    app.set_notice_text(message(format!("Ошибка чтения файла: {e}")));
                    return;
                }
            };
            app.set_busy(true);
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            let cache2 = Arc::clone(&cache);
            let globe2 = Arc::clone(&globe);
            rt.spawn(async move {
                let res = api2.import_backup(&bytes, &pass).await;
                let w3 = w2.clone();
                if res.is_ok() {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(app) = w3.upgrade() {
                            app.set_backup_passphrase(SharedString::new());
                        }
                    });
                }
                push_snapshot_with_notice(
                    w2,
                    api2,
                    cache2,
                    globe2,
                    match &res {
                        Ok(()) => "Резервная копия успешно восстановлена.".into(),
                        Err(e) => format!("{e:#}"),
                    },
                    res.is_err(),
                );
            });
        });
    }

    // Logs
    {
        let w = w.clone();
        let api = Arc::clone(api);
        let rt = Arc::clone(rt);
        window.on_refresh_logs(move || {
            let w2 = w.clone();
            let api2 = Arc::clone(&api);
            rt.spawn(async move {
                let entries = api2.logs_async().await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = w2.upgrade() {
                        let model: Vec<UiLog> = entries
                            .into_iter()
                            .rev()
                            .map(|e| UiLog {
                                engine: SharedString::from(e.engine),
                                level: SharedString::from(e.level),
                                message: message(e.message),
                            })
                            .collect();
                        app.set_logs(ModelRc::new(VecModel::from(model)));
                    }
                });
            });
        });
    }
}

fn current_settings(cache: &Arc<Mutex<UiCache>>) -> Option<Settings> {
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snapshot
        .as_ref()
        .map(|s| s.settings.clone())
}

fn build_globe_scene(snap: &Snapshot) -> GlobeScene {
    let connected = snap.status.phase == Phase::Connected;
    let origin = if snap.settings.share_origin_location {
        snap.origin_location
            .as_ref()
            .map(|loc| (loc.latitude as f32, loc.longitude as f32))
    } else {
        None
    };

    // Determine ordered server IDs to display on the globe (active routes when connected,
    // or configured route targets when disconnected so the map previews routes cleanly).
    let mut display_ids: Vec<String> = Vec::new();
    if connected {
        for id in &snap.status.active_profile_ids {
            if !display_ids.contains(id) {
                display_ids.push(id.clone());
            }
        }
    }
    for hops in &snap.route_hops {
        for id in hops {
            if !display_ids.contains(id) {
                display_ids.push(id.clone());
            }
        }
    }

    let mut color_by_id: HashMap<&str, [u8; 3]> = HashMap::new();
    let mut loc_by_id: HashMap<&str, (f32, f32)> = HashMap::new();
    let mut active_nodes = Vec::new();
    let mut markers = Vec::new();

    for (idx, id) in display_ids.iter().enumerate() {
        let Some(p) = snap.profiles.iter().find(|p| &p.id == id) else {
            continue;
        };
        let rgb = MARKER_COLORS[idx % MARKER_COLORS.len()];
        let is_active = connected && snap.status.active_profile_ids.contains(&p.id);
        color_by_id.insert(p.id.as_str(), rgb);

        let (has_loc, lat, lon, label) = match &p.location {
            Some(loc) => {
                let coords = (loc.latitude as f32, loc.longitude as f32);
                loc_by_id.insert(p.id.as_str(), coords);
                markers.push(GlobeMarker {
                    lat: coords.0,
                    lon: coords.1,
                    color: rgb,
                    active: is_active,
                });
                (true, coords.0, coords.1, loc.label.clone())
            }
            None => (false, 0.0, 0.0, String::new()),
        };

        active_nodes.push(UiActiveNode {
            id: SharedString::from(&p.id),
            name: SharedString::from(&p.name),
            location_label: SharedString::from(label),
            has_location: has_loc,
            lat,
            lon,
            dot_color: Color::from_rgb_u8(rgb[0], rgb[1], rgb[2]),
        });
    }

    // Build geodesic 3D arcs for every configured route (Origin -> Hop1 -> Hop2 -> ...).
    let mut arcs = Vec::new();
    for hops in &snap.route_hops {
        let resolved: Vec<_> = hops
            .iter()
            .map(|id| {
                let coords = *loc_by_id.get(id.as_str())?;
                let col = *color_by_id.get(id.as_str()).unwrap_or(&MARKER_COLORS[0]);
                let is_active = connected && snap.status.active_profile_ids.contains(id);
                Some((coords, col, is_active))
            })
            .collect();
        if let Some(Some((first_coords, first_col, first_active))) = resolved.first().copied() {
            if let Some(orig) = origin {
                arcs.push(GlobeArc {
                    from: orig,
                    to: first_coords,
                    color: first_col,
                    active: first_active,
                });
            }
        }
        for pair in resolved.windows(2) {
            if let [Some(a), Some(b)] = pair {
                arcs.push(GlobeArc {
                    from: a.0,
                    to: b.0,
                    color: b.1,
                    active: a.2 && b.2,
                });
            }
        }
    }

    // Concise human-readable route summary in the globe header (e.g. "Москва → Амстердам").
    let mut route_parts: Vec<String> = Vec::new();
    if snap.settings.share_origin_location
        && let Some(orig) = &snap.origin_location
    {
        let city = orig.label.split(',').next().unwrap_or(&orig.label).trim();
        if !city.is_empty() {
            route_parts.push(city.to_owned());
        }
    }
    if let Some(primary_hops) = snap.route_hops.first() {
        for id in primary_hops {
            if let Some(p) = snap.profiles.iter().find(|p| &p.id == id) {
                let hop_label = p
                    .location
                    .as_ref()
                    .and_then(|l| l.label.split(',').next())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(p.name.as_str());
                route_parts.push(hop_label.to_owned());
            }
        }
    }
    let route_summary = if route_parts.len() >= 2 {
        route_parts.join(" → ")
    } else if route_parts.len() == 1 && origin.is_none() && !snap.route_hops.is_empty() {
        format!("→ {}", route_parts[0])
    } else {
        String::new()
    };

    GlobeScene {
        origin,
        markers,
        arcs,
        active_nodes,
        route_summary,
    }
}

fn scene_focus_points(scene: &GlobeScene) -> Vec<(f32, f32)> {
    let mut pts = Vec::new();
    if let Some(o) = scene.origin {
        pts.push(o);
    }
    for m in &scene.markers {
        pts.push((m.lat, m.lon));
    }
    pts
}

fn render_globe_into(
    app: &AppWindow,
    cache: &Arc<Mutex<UiCache>>,
    globe: &Arc<Mutex<GlobeRenderer>>,
) {
    let (scene, phase) = {
        let c = cache.lock().unwrap_or_else(|e| e.into_inner());
        let Some(snap) = &c.snapshot else { return };
        (build_globe_scene(snap), c.pulse_phase)
    };
    let mut renderer = globe.lock().unwrap_or_else(|e| e.into_inner());
    app.set_globe_image(renderer.render(
        GLOBE_SIZE,
        scene.origin,
        &scene.markers,
        &scene.arcs,
        phase,
    ));
}

fn push_snapshot(
    win: Weak<AppWindow>,
    api: Arc<BrewerApi>,
    cache: Arc<Mutex<UiCache>>,
    globe: Arc<Mutex<GlobeRenderer>>,
    error: Option<String>,
) {
    let snap = api.snapshot().ok();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(app) = win.upgrade() else { return };
        app.set_busy(false);
        if let Some(err) = error {
            app.set_notice_is_error(true);
            app.set_notice_text(message(err));
        }
        if let Some(snap) = snap {
            cache.lock().unwrap_or_else(|e| e.into_inner()).snapshot = Some(snap);
            apply_snapshot(&app, &cache, &globe);
        }
    });
}

fn push_snapshot_with_notice(
    win: Weak<AppWindow>,
    api: Arc<BrewerApi>,
    cache: Arc<Mutex<UiCache>>,
    globe: Arc<Mutex<GlobeRenderer>>,
    notice: String,
    is_error: bool,
) {
    let snap = api.snapshot().ok();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(app) = win.upgrade() else { return };
        app.set_busy(false);
        app.set_notice_is_error(is_error);
        app.set_notice_text(message(notice));
        if let Some(snap) = snap {
            cache.lock().unwrap_or_else(|e| e.into_inner()).snapshot = Some(snap);
            apply_snapshot(&app, &cache, &globe);
        }
    });
}

fn apply_snapshot(app: &AppWindow, cache: &Arc<Mutex<UiCache>>, globe: &Arc<Mutex<GlobeRenderer>>) {
    let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
    let Some(snap) = c.snapshot.clone() else {
        return;
    };
    let profile_filter = c.profile_filter.trim().to_lowercase();
    let testing_pid = c.testing_profile_id.clone();
    let editor_selected = c.editor_selected_lists.clone();

    let st = &snap.status;
    let connected = st.phase == Phase::Connected;
    let changing = matches!(st.phase, Phase::Connecting | Phase::Disconnecting);
    app.set_disconnecting(st.phase == Phase::Disconnecting);
    app.set_connected(connected);
    app.set_changing(changing);
    app.set_elevated(snap.elevated);
    app.set_daemon_available(snap.daemon_available);
    app.set_daemon_binary_found(snap.daemon_binary_found);
    app.set_using_daemon(st.using_daemon);
    app.set_sing_box_installed(st.sing_box_installed);
    app.set_xray_installed(st.xray_installed);
    app.set_xray_running(st.xray_running);
    app.set_kill_switch_engaged(st.kill_switch_engaged);
    app.set_runtime_error(message(st.error.as_deref().unwrap_or_default()));

    // Origin & route globe consent state
    app.set_origin_sharing_enabled(snap.settings.share_origin_location);
    if snap.settings.share_origin_location
        && let Some(orig) = &snap.origin_location
    {
        app.set_has_origin(true);
        app.set_origin_label(SharedString::from(&orig.label));
        app.set_origin_lat(orig.latitude as f32);
        app.set_origin_lon(orig.longitude as f32);
    } else {
        app.set_has_origin(false);
        app.set_origin_label(SharedString::new());
        app.set_origin_lat(0.0);
        app.set_origin_lon(0.0);
    }

    let port = st.proxy_port.unwrap_or(snap.settings.port);
    app.set_proxy_address(SharedString::from(format!("127.0.0.1:{port}")));
    app.set_mode_tun(snap.settings.mode == ConnectionMode::Tun);
    app.set_draft_port(SharedString::from(snap.settings.port.to_string()));
    app.set_draft_bypass_lan(snap.settings.bypass_lan);
    app.set_draft_system_proxy(snap.settings.system_proxy);
    app.set_draft_autostart(snap.settings.autostart);
    app.set_draft_auto_connect(snap.settings.auto_connect);
    app.set_draft_kill_switch(snap.settings.kill_switch);
    app.set_draft_xray_enabled(snap.settings.xray_enabled);

    let list_region_filter = c.list_region_filter;
    app.set_routing_enabled(snap.settings.routing_enabled);
    app.set_routing_mode(match snap.settings.routing_mode {
        RoutingMode::Whitelist => 0,
        RoutingMode::Blacklist => 1,
    });
    app.set_list_region_filter(list_region_filter);

    let enabled_rules = snap.rules.iter().filter(|r| r.enabled).count();
    let active_lists_count = snap.settings.active_list_ids.len();
    let has_route = snap.settings.selected_profile_id.is_some()
        || !snap.settings.chain_profile_ids.is_empty()
        || (snap.settings.routing_enabled && (enabled_rules > 0 || active_lists_count > 0));
    app.set_can_connect(has_route);
    app.set_rules_count_text(SharedString::from(format!(
        "{enabled_rules}/{}",
        snap.rules.len()
    )));

    let speed_text = snap
        .settings
        .selected_profile_id
        .as_deref()
        .and_then(|id| {
            if let Some(t) = snap.profile_tests.get(id) {
                Some(format!("{} мс · {:.1} Мбит/с", t.ping_ms, t.download_mbps))
            } else {
                snap.profile_test_errors
                    .get(id)
                    .map(|e| format!("Ошибка теста: {e}"))
            }
        })
        .unwrap_or_default();
    app.set_selected_profile_speed_text(message(speed_text));

    // Selectable profiles dropdown (index 0 = Direct)
    let mut names = vec![SharedString::from(label("Напрямую"))];
    let mut ids: Vec<Option<String>> = vec![None];
    for p in &snap.profiles {
        if snap.settings.xray_enabled || !p.requires_xray {
            names.push(SharedString::from(&p.name));
            ids.push(Some(p.id.clone()));
        }
    }
    let selected_idx = ids
        .iter()
        .position(|id| id.as_deref() == snap.settings.selected_profile_id.as_deref())
        .unwrap_or(0);
    c.selectable_ids = ids;
    app.set_selectable_profile_names(ModelRc::new(VecModel::from(names)));
    app.set_selected_default_index(selected_idx as i32);

    let default_label = if !snap.settings.chain_profile_ids.is_empty() {
        snap.settings
            .chain_profile_ids
            .iter()
            .map(|id| {
                snap.profiles
                    .iter()
                    .find(|p| &p.id == id)
                    .map(|p| p.name.as_str())
                    .unwrap_or("?")
            })
            .collect::<Vec<_>>()
            .join(" → ")
    } else if let Some(id) = &snap.settings.selected_profile_id {
        snap.profiles
            .iter()
            .find(|p| &p.id == id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| label("Напрямую").into())
    } else {
        label("Напрямую").into()
    };
    app.set_has_profile(
        snap.settings.selected_profile_id.is_some() || !snap.settings.chain_profile_ids.is_empty(),
    );
    let location = snap
        .settings
        .chain_profile_ids
        .last()
        .or(snap.settings.selected_profile_id.as_ref())
        .and_then(|id| snap.profiles.iter().find(|p| &p.id == id))
        .and_then(|p| p.location.as_ref())
        .map(|loc| loc.label.split(',').next().unwrap_or_default().trim())
        .unwrap_or_default();
    app.set_location_title(location.into());
    app.set_default_route_label(SharedString::from(default_label));

    // Active nodes, 3D geodesic route arcs & globe render (preserving user rotation!).
    let scene = build_globe_scene(&snap);
    let badge_text = if connected {
        format!("{} активных", st.active_profile_ids.len())
    } else {
        format!("{} узлов", scene.active_nodes.len())
    };
    app.set_active_count_text(message(badge_text));
    app.set_route_summary_text(SharedString::from(scene.route_summary.clone()));
    app.set_active_nodes(ModelRc::new(VecModel::from(scene.active_nodes.clone())));

    let phase = c.pulse_phase;
    let should_auto_frame = !c.user_dragged_globe && !c.auto_framed_globe;
    let focus_pts = if should_auto_frame {
        scene_focus_points(&scene)
    } else {
        Vec::new()
    };
    if should_auto_frame && !focus_pts.is_empty() {
        c.auto_framed_globe = true;
    }
    drop(c);

    {
        let mut renderer = globe.lock().unwrap_or_else(|e| e.into_inner());
        if !focus_pts.is_empty() {
            renderer.focus_points(&focus_pts);
        }
        app.set_globe_image(renderer.render(
            GLOBE_SIZE,
            scene.origin,
            &scene.markers,
            &scene.arcs,
            phase,
        ));
    }

    // Batch status
    if let Some(batch) = &st.profile_test_batch {
        app.set_batch_running(batch.running);
        let text = if batch.running {
            format!("Проверка серверов: {} из {}", batch.completed, batch.total)
        } else if batch.cancelled {
            format!(
                "Проверка остановлена · {} из {}",
                batch.completed, batch.total
            )
        } else {
            format!(
                "Проверка завершена · {} из {}",
                batch.completed, batch.total
            )
        };
        app.set_batch_status_text(message(text));
    } else {
        app.set_batch_running(false);
        app.set_batch_status_text(SharedString::new());
    }

    // Profiles list (filtered)
    let ui_profiles: Vec<UiProfile> = snap
        .profiles
        .iter()
        .filter(|p| {
            profile_filter.is_empty()
                || p.name.to_lowercase().contains(&profile_filter)
                || p.host.to_lowercase().contains(&profile_filter)
                || p.protocol.to_lowercase().contains(&profile_filter)
                || p.location
                    .as_ref()
                    .is_some_and(|l| l.label.to_lowercase().contains(&profile_filter))
        })
        .map(|p| {
            let test = snap.profile_tests.get(&p.id);
            let err = snap
                .profile_test_errors
                .get(&p.id)
                .cloned()
                .unwrap_or_default();
            let testing = testing_pid.as_deref() == Some(p.id.as_str())
                || st.profile_test_batch.as_ref().is_some_and(|b| {
                    b.running
                        && (b.current_profile_id.as_deref() == Some(p.id.as_str())
                            || b.active_profile_ids.iter().any(|id| id == &p.id))
                });
            UiProfile {
                id: SharedString::from(&p.id),
                name: SharedString::from(&p.name),
                protocol: SharedString::from(p.protocol.to_uppercase()),
                address: SharedString::from(format!("{}:{}", p.host, p.port)),
                requires_xray: p.requires_xray,
                active: st.active_profile_ids.contains(&p.id),
                location_label: SharedString::from(
                    p.location
                        .as_ref()
                        .map(|l| l.label.as_str())
                        .unwrap_or_default(),
                ),
                has_location: p.location.is_some(),
                lat: p.location.as_ref().map_or(0.0, |l| l.latitude as f32),
                lon: p.location.as_ref().map_or(0.0, |l| l.longitude as f32),
                ping_text: message(
                    test.map(|t| format!("{} мс", t.ping_ms))
                        .unwrap_or_default(),
                ),
                speed_text: message(
                    test.map(|t| format!("{:.1} Мбит/с", t.download_mbps))
                        .unwrap_or_default(),
                ),
                test_error: message(err),
                testing,
            }
        })
        .collect();
    app.set_profiles(ModelRc::new(VecModel::from(ui_profiles)));

    // Subscriptions
    let ui_subs: Vec<UiSubscription> = snap
        .subscriptions
        .iter()
        .map(|s| UiSubscription {
            id: SharedString::from(&s.id),
            name: SharedString::from(&s.name),
            count_text: message(format!("Профилей: {}", s.profile_count)),
        })
        .collect();
    app.set_subscriptions(ModelRc::new(VecModel::from(ui_subs)));

    // Domain & IP lists
    let ui_lists: Vec<UiDomainList> = snap
        .domain_lists
        .iter()
        .map(|l| UiDomainList {
            id: SharedString::from(&l.id),
            name: SharedString::from(if l.custom {
                l.name.as_str()
            } else {
                label(&l.name)
            }),
            description: SharedString::from(label(&l.description)),
            region: SharedString::from(if l.region == "CUSTOM" {
                "URL"
            } else {
                l.region
            }),
            role_label: SharedString::from(match l.role {
                "whitelist" => label("Белый"),
                "blacklist" => label("Чёрный"),
                _ => label("Универс."),
            }),
            active: l.active,
            installed: l.installed,
            compiled: l.compiled,
            custom: l.custom,
            kind_label: SharedString::from(match l.kind {
                "domains+ips" => label("домены + IP"),
                "ips" => "IP / CIDR",
                _ => label("домены"),
            }),
            url: SharedString::from(l.url.as_deref().unwrap_or_default()),
            selected_in_editor: editor_selected.contains(&l.id),
        })
        .collect();

    let main_lists: Vec<UiDomainList> = snap
        .domain_lists
        .iter()
        .zip(ui_lists.iter())
        .filter(|(raw, _)| {
            let mode_ok = match snap.settings.routing_mode {
                RoutingMode::Whitelist => matches!(raw.role, "whitelist" | "any"),
                RoutingMode::Blacklist => matches!(raw.role, "blacklist" | "any"),
            };
            let region_ok = match list_region_filter {
                1 => raw.region == "RU",
                2 => raw.region == "CN",
                3 => raw.region == "IR",
                4 => raw.region == "EU",
                5 => matches!(raw.region, "APP" | "CUSTOM"),
                _ => true,
            };
            mode_ok && region_ok
        })
        .map(|(_, ui)| ui.clone())
        .collect();

    app.set_domain_lists(ModelRc::new(VecModel::from(ui_lists)));
    app.set_main_screen_lists(ModelRc::new(VecModel::from(main_lists)));

    // Route rules
    let ui_rules: Vec<UiRule> = snap
        .rules
        .iter()
        .map(|r| {
            let mut parts = Vec::new();
            if !r.domains.is_empty() {
                let head: Vec<_> = r.domains.iter().take(2).cloned().collect();
                let suffix = if r.domains.len() > 2 {
                    format!(" +{}", r.domains.len() - 2)
                } else {
                    String::new()
                };
                parts.push(format!("{}{}", head.join(", "), suffix));
            }
            if !r.processes.is_empty() {
                parts.push(message(format!("{} прилож.", r.processes.len())).to_string());
            }
            if !r.domain_lists.is_empty() {
                let names: Vec<_> = r
                    .domain_lists
                    .iter()
                    .map(|id| {
                        snap.domain_lists
                            .iter()
                            .find(|l| &l.id == id)
                            .map(|l| {
                                if l.custom {
                                    l.name.as_str()
                                } else {
                                    label(&l.name)
                                }
                            })
                            .unwrap_or(id.as_str())
                    })
                    .collect();
                parts.push(names.join(", "));
            }
            let target = match r.action {
                RuleAction::Direct => label("Напрямую").to_owned(),
                RuleAction::Block => label("Блокировать").to_owned(),
                RuleAction::Profile => r
                    .profile_id
                    .as_deref()
                    .and_then(|id| snap.profiles.iter().find(|p| p.id == id))
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| label("Профиль не выбран").into()),
                RuleAction::Chain => r
                    .chain_profile_ids
                    .iter()
                    .map(|id| {
                        snap.profiles
                            .iter()
                            .find(|p| &p.id == id)
                            .map(|p| p.name.as_str())
                            .unwrap_or("?")
                    })
                    .collect::<Vec<_>>()
                    .join(" → "),
            };
            UiRule {
                id: SharedString::from(&r.id),
                name: SharedString::from(&r.name),
                enabled: r.enabled,
                summary: SharedString::from(parts.join(" · ")),
                target_label: SharedString::from(target),
            }
        })
        .collect();
    app.set_rules(ModelRc::new(VecModel::from(ui_rules)));
}

fn apply_telemetry(app: &AppWindow, tel: &TelemetrySnapshot, filter: &str) {
    app.set_speed_down_text(SharedString::from(format_rate(tel.traffic.down_bps)));
    app.set_speed_up_text(SharedString::from(format_rate(tel.traffic.up_bps)));
    app.set_total_traffic_text(SharedString::from(format!(
        "↓ {} · ↑ {}",
        format_bytes(tel.traffic.download_total),
        format_bytes(tel.traffic.upload_total)
    )));
    app.set_active_connections_count(tel.traffic.active_connections as i32);

    if app.get_active_page() != 1 {
        return;
    }
    let q = filter.trim().to_lowercase();
    let rows: Vec<UiConnection> = tel
        .connections
        .iter()
        .filter(|c| matches_conn_filter(c, &q))
        .map(|c| UiConnection {
            host: SharedString::from(format!("{}:{}", c.host, c.destination_port)),
            process: SharedString::from(if c.process.is_empty() {
                "—"
            } else {
                &c.process
            }),
            rule: SharedString::from(label(&c.rule)),
            outbound: SharedString::from(label(&c.outbound)),
            traffic: SharedString::from(format!(
                "↓ {} / ↑ {}",
                format_bytes(c.download),
                format_bytes(c.upload)
            )),
            active: c.active,
        })
        .collect();
    app.set_connections(ModelRc::new(VecModel::from(rows)));
}

fn matches_conn_filter(c: &ConnectionRecord, q: &str) -> bool {
    q.is_empty()
        || c.host.to_lowercase().contains(q)
        || c.destination_ip.to_lowercase().contains(q)
        || c.process.to_lowercase().contains(q)
        || c.rule.to_lowercase().contains(q)
        || c.outbound.to_lowercase().contains(q)
}

fn format_rate(bps: u64) -> String {
    format!(
        "{}/{}",
        format_bytes(bps),
        if i18n::english() { "s" } else { "с" }
    )
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!(
            "{:.2} {}",
            b / GB,
            if i18n::english() { "GB" } else { "ГБ" }
        )
    } else if b >= MB {
        format!(
            "{:.1} {}",
            b / MB,
            if i18n::english() { "MB" } else { "МБ" }
        )
    } else if b >= KB {
        format!(
            "{:.0} {}",
            b / KB,
            if i18n::english() { "KB" } else { "КБ" }
        )
    } else {
        format!("{bytes} {}", if i18n::english() { "B" } else { "Б" })
    }
}

#[cfg(debug_assertions)]
mod preview;
