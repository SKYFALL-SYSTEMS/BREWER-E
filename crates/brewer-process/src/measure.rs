use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::{Client, Proxy, redirect::Policy};
use serde::Serialize;
use serde_json::json;
use tokio::time::{Instant, timeout};
use uuid::Uuid;

use crate::{Journal, StartConfig, provision::Provisioner, session::Session};

const TEST_ENDPOINT: &str = "https://speed.cloudflare.com/__down";
const DOWNLOAD_LIMIT: u64 = 8 * 1024 * 1024;
const DOWNLOAD_WINDOW: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug)]
pub struct MeasureOptions {
    pub download_limit: u64,
    pub download_window: Duration,
    pub connect_timeout: Duration,
}

impl Default for MeasureOptions {
    fn default() -> Self {
        Self {
            download_limit: DOWNLOAD_LIMIT,
            download_window: DOWNLOAD_WINDOW,
            connect_timeout: Duration::from_secs(8),
        }
    }
}

impl MeasureOptions {
    pub fn fast_batch() -> Self {
        Self {
            download_limit: 4 * 1024 * 1024,
            download_window: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(6),
        }
    }
}

#[derive(Clone, Debug, serde::Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileTest {
    pub ping_ms: u64,
    pub download_mbps: f64,
    pub bytes_downloaded: u64,
}

pub(crate) async fn run_with_options(
    provision: &Provisioner,
    journal: &Journal,
    mut config: StartConfig,
    socks_port: u16,
    options: MeasureOptions,
) -> Result<ProfileTest> {
    let proxy = configure_proxy(&mut config, socks_port)?;
    let client = Client::builder()
        .no_proxy()
        .proxy(proxy)
        .https_only(true)
        .redirect(Policy::none())
        .connect_timeout(options.connect_timeout)
        .timeout(Duration::from_secs(18))
        .build()?;

    let mut session = Session::start(provision, journal, config).await?;
    let measured = tokio::select! {
        outcome = measure(&client, options) => outcome,
        exit = session.wait_for_exit() => {
            Err(anyhow::anyhow!("Ядро тестового подключения завершилось. {exit}"))
        }
    };
    let stopped = session.stop().await;

    let measured = measured?;
    stopped?;
    Ok(measured)
}

fn configure_proxy(config: &mut StartConfig, port: u16) -> Result<Proxy> {
    let inbounds = config.sing_box["inbounds"]
        .as_array_mut()
        .context("Отсутствует входящее подключение для теста")?;
    let mut selected = None;
    for inbound in inbounds {
        let kind = inbound["type"].as_str();
        ensure!(
            matches!(kind, Some("mixed" | "socks"))
                && inbound["listen"].as_str() == Some("127.0.0.1")
                && inbound["set_system_proxy"].as_bool() != Some(true),
            "Для теста нужны локальные прокси без изменения настроек системы."
        );
        let inbound_port = inbound["listen_port"]
            .as_u64()
            .and_then(|port| u16::try_from(port).ok())
            .filter(|port| *port != 0)
            .context("Порт тестового подключения не задан")?;
        if inbound_port == port {
            ensure!(
                kind == Some("mixed") && selected.is_none(),
                "Для теста нужен отдельный локальный прокси."
            );
            selected = Some(inbound);
        } else {
            ensure!(
                inbound["users"]
                    .as_array()
                    .is_some_and(|users| !users.is_empty()),
                "Локальный мост для теста должен требовать пароль."
            );
        }
        if !config.ready_ports.contains(&inbound_port) {
            config.ready_ports.push(inbound_port);
        }
    }
    let inbound = selected.context("Для теста нужен отдельный локальный прокси")?;
    let user = "brewer";
    let password = Uuid::new_v4().simple().to_string();
    inbound["users"] = json!([{ "username": user, "password": password }]);
    inbound["set_system_proxy"] = json!(false);

    Ok(Proxy::all(format!(
        "socks5h://{user}:{password}@127.0.0.1:{port}"
    ))?)
}

async fn measure(client: &Client, options: MeasureOptions) -> Result<ProfileTest> {
    let ping_start = Instant::now();
    let ping = client
        .get(TEST_ENDPOINT)
        .query(&[("bytes", 0)])
        .send()
        .await
        .context("Не удалось измерить задержку через профиль")?;
    ensure!(
        ping.status().is_success(),
        "Сервис измерения отклонил запрос."
    );
    let ping_ms = ping_start.elapsed().as_millis().max(1) as u64;
    drop(ping);

    let limit = options.download_limit;
    let mut response = client
        .get(TEST_ENDPOINT)
        .query(&[("bytes", limit)])
        .send()
        .await
        .context("Не удалось начать загрузку через профиль")?;
    ensure!(
        response.status().is_success(),
        "Сервис измерения отклонил загрузку."
    );

    let download_start = Instant::now();
    let mut bytes_downloaded = 0;
    let download = async {
        while bytes_downloaded < limit {
            let Some(chunk) = response.chunk().await? else {
                break;
            };
            bytes_downloaded += (chunk.len() as u64).min(limit - bytes_downloaded);
        }
        Ok::<(), reqwest::Error>(())
    };
    if let Ok(result) = timeout(options.download_window, download).await {
        result.context("Загрузка через профиль прервалась")?;
    }
    ensure!(
        bytes_downloaded > 0,
        "Через профиль не удалось загрузить данные."
    );

    let elapsed = download_start.elapsed().as_secs_f64().max(0.001);
    let download_mbps = bytes_downloaded as f64 * 8.0 / elapsed / 1_000_000.0;
    Ok(ProfileTest {
        ping_ms,
        download_mbps,
        bytes_downloaded,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_proxy_preserves_the_authenticated_xray_bridge() -> Result<()> {
        let reverse = json!({
            "type": "mixed",
            "listen": "127.0.0.1",
            "listen_port": 24502,
            "users": [{ "username": "reverse", "password": "fixture" }]
        });
        let mut config = StartConfig {
            sing_box: json!({
                "inbounds": [
                    { "type": "mixed", "listen": "127.0.0.1", "listen_port": 24501 },
                    reverse.clone()
                ]
            }),
            xray: None,
            ready_ports: vec![24501],
            clash_api: None,
            system_proxy_port: None,
            kill_switch: false,
            meta: None,
        };

        configure_proxy(&mut config, 24501)?;

        assert_eq!(config.ready_ports, vec![24501, 24502]);
        assert_eq!(config.sing_box["inbounds"][1], reverse);
        assert_eq!(
            config.sing_box["inbounds"][0]["users"][0]["username"],
            "brewer"
        );
        assert_eq!(config.sing_box["inbounds"][0]["set_system_proxy"], false);
        Ok(())
    }
}
