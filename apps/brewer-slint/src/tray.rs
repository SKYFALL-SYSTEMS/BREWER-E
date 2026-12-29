use anyhow::{Context, Result};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const LOGO_PNG: &[u8] = include_bytes!("../assets/logo.png");

#[derive(Clone, Copy, Debug)]
pub enum TrayAction {
    Open,
    Connect,
    Disconnect,
    Quit,
}

pub struct TrayHandle {
    _icon: TrayIcon,
    actions: [MenuItem; 4],
}

impl TrayHandle {
    pub fn relabel(&self) {
        for (item, title) in
            self.actions
                .iter()
                .zip(["Открыть BREWER-E", "Подключиться", "Отключиться", "Выйти"])
        {
            item.set_text(crate::i18n::label(title));
        }
    }
}

pub fn decode_logo_rgba() -> Result<(Vec<u8>, u32, u32)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(LOGO_PNG));
    let mut reader = decoder
        .read_info()
        .context("Не удалось прочитать PNG-логотип")?;
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader
        .next_frame(&mut buf)
        .context("Не удалось декодировать логотип")?;
    let bytes = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => bytes
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        _ => anyhow::bail!("Неподдерживаемый формат PNG-логотипа"),
    };
    Ok((rgba, info.width, info.height))
}

fn downscale_icon(rgba: &[u8], w: u32, h: u32, dst: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dst * dst * 4) as usize];
    for y in 0..dst {
        let sy = ((y as f32 + 0.5) * h as f32 / dst as f32)
            .floor()
            .min((h - 1) as f32) as u32;
        for x in 0..dst {
            let sx = ((x as f32 + 0.5) * w as f32 / dst as f32)
                .floor()
                .min((w - 1) as f32) as u32;
            let s = ((sy * w + sx) * 4) as usize;
            let d = ((y * dst + x) * 4) as usize;
            out[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
        }
    }
    out
}

pub fn install(on_action: impl Fn(TrayAction) + Send + Sync + 'static) -> Result<TrayHandle> {
    let open = MenuItem::with_id("open", "Открыть BREWER-E", true, None);
    let connect = MenuItem::with_id("connect", "Подключиться", true, None);
    let disconnect = MenuItem::with_id("disconnect", "Отключиться", true, None);
    let sep = PredefinedMenuItem::separator();
    let quit = MenuItem::with_id("quit", "Выйти", true, None);

    let menu = Menu::new();
    menu.append_items(&[&open, &connect, &disconnect, &sep, &quit])
        .context("Не удалось собрать меню трея")?;

    let (rgba, w, h) = decode_logo_rgba()?;
    let small = downscale_icon(&rgba, w, h, 32);
    let icon = Icon::from_rgba(small, 32, 32).context("Не удалось создать иконку трея")?;

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("BREWER-E 0.12.0-rc.1")
        .with_icon(icon)
        .with_menu_on_left_click(false)
        .build()
        .context("Не удалось установить иконку трея")?;

    let handler = std::sync::Arc::new(on_action);
    let h_menu = std::sync::Arc::clone(&handler);
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| match event.id.0.as_str() {
        "open" => h_menu(TrayAction::Open),
        "connect" => h_menu(TrayAction::Connect),
        "disconnect" => h_menu(TrayAction::Disconnect),
        "quit" => h_menu(TrayAction::Quit),
        _ => {}
    }));

    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            handler(TrayAction::Open);
        }
    }));

    Ok(TrayHandle {
        _icon: tray,
        actions: [open, connect, disconnect, quit],
    })
}
