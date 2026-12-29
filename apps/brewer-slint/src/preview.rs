//! Offline UI review. Never constructs BrewerApi, starts services or opens real profiles.
use super::*;

pub fn capture() -> Result<()> {
    let win = AppWindow::new()?;
    i18n::select("ru")?;
    let (rgba, w, h) = tray::decode_logo_rgba()?;
    let mut logo = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    logo.make_mut_bytes().copy_from_slice(&rgba);
    win.set_brand_logo(Image::from_rgba8(logo));
    win.set_location_title("Рига".into());
    win.set_default_route_label("Латвия · VLESS".into());
    win.set_has_profile(true);
    win.set_connected(true);
    win.set_can_connect(true);
    win.set_mode_tun(true);
    win.set_daemon_available(true);
    win.set_sing_box_installed(true);
    win.set_selectable_profile_names(ModelRc::new(VecModel::from(vec![
        "Напрямую".into(),
        "Латвия · VLESS".into(),
        "Берлин".into(),
    ])));
    win.set_selected_default_index(1);
    win.set_rules_count_text("3/7".into());
    win.set_speed_down_text("24.7 Мбит/с".into());
    win.set_speed_up_text("3.2 Мбит/с".into());
    win.set_active_connections_count(64);
    let mut globe = GlobeRenderer::new();
    globe.focus(43.0, -8.0);
    let from = (40.71, -74.01);
    let to = (56.95, 24.11);
    let color = MARKER_COLORS[0];
    win.set_globe_image(globe.render(
        GLOBE_SIZE,
        Some(from),
        &[GlobeMarker {
            lat: to.0,
            lon: to.1,
            color,
            active: true,
        }],
        &[GlobeArc {
            from,
            to,
            color,
            active: true,
        }],
        0.62,
    ));
    win.show()?;
    let timer = Timer::default();
    let weak = win.as_weak();
    let mut page = 0;
    timer.start(TimerMode::Repeated, Duration::from_millis(450), move || {
        let w = weak.upgrade().unwrap();
        let pixels = w.window().take_snapshot().expect("Slint snapshot");
        let out = std::fs::File::create(format!("preview-{page}.png")).unwrap();
        let mut png = png::Encoder::new(out, pixels.width(), pixels.height());
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()
            .unwrap()
            .write_image_data(pixels.as_bytes())
            .unwrap();
        page += 1;
        if page == 5 {
            i18n::select("en").unwrap();
            w.set_location_title("Riga".into());
            w.set_default_route_label("Latvia · VLESS".into());
            w.set_selectable_profile_names(ModelRc::new(VecModel::from(vec![
                "Direct".into(),
                "Latvia · VLESS".into(),
                "Berlin".into(),
            ])));
            w.set_speed_down_text("24.7 Mbps".into());
            w.set_speed_up_text("3.2 Mbps".into());
            w.set_active_page(0);
        } else if page == 6 {
            w.set_expanded(true);
        } else if page == 7 {
            slint::quit_event_loop().unwrap();
        } else {
            w.set_active_page(page);
        }
    });
    slint::run_event_loop()?;
    Ok(())
}
