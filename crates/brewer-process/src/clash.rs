use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;

const HISTORY_LIMIT: usize = 120;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrafficStats {
    pub up_bps: u64,
    pub down_bps: u64,
    pub upload_total: u64,
    pub download_total: u64,
    pub active_connections: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionRecord {
    pub id: String,
    pub host: String,
    pub destination_ip: String,
    pub destination_port: String,
    pub process: String,
    pub rule: String,
    pub outbound: String,
    pub upload: u64,
    pub download: u64,
    pub active: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySnapshot {
    pub traffic: TrafficStats,
    pub connections: Vec<ConnectionRecord>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawConnectionsResponse {
    #[serde(default)]
    download_total: u64,
    #[serde(default)]
    upload_total: u64,
    #[serde(default)]
    connections: Vec<RawConnection>,
}

#[derive(Deserialize)]
struct RawConnection {
    id: String,
    metadata: RawMetadata,
    #[serde(default)]
    upload: u64,
    #[serde(default)]
    download: u64,
    #[serde(default)]
    chains: Vec<String>,
    #[serde(default)]
    rule: String,
    #[serde(default, rename = "rulePayload")]
    rule_payload: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMetadata {
    #[serde(default)]
    host: String,
    #[serde(default, rename = "destinationIP")]
    destination_ip: String,
    #[serde(default)]
    destination_port: String,
    #[serde(default)]
    process_path: String,
}

#[derive(Default)]
struct State {
    last_sample: Option<(Instant, u64, u64)>,
    history: VecDeque<ConnectionRecord>,
}

pub struct ClashClient {
    base_url: String,
    secret: String,
    client: Client,
    labels: BTreeMap<String, String>,
    state: Mutex<State>,
}

impl ClashClient {
    pub fn new(port: u16, secret: String, labels: BTreeMap<String, String>) -> Result<Self> {
        let client = Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(4))
            .build()
            .context("Не удалось создать клиент Clash API")?;
        Ok(Self {
            base_url: format!("http://127.0.0.1:{port}"),
            secret,
            client,
            labels,
            state: Mutex::default(),
        })
    }

    pub async fn telemetry(&self) -> Result<TelemetrySnapshot> {
        let raw: RawConnectionsResponse = self
            .client
            .get(format!("{}/connections", self.base_url))
            .bearer_auth(&self.secret)
            .send()
            .await
            .context("Clash API недоступен")?
            .error_for_status()
            .context("Clash API вернул ошибку")?
            .json()
            .await
            .context("Некорректный ответ Clash API")?;

        let now = Instant::now();
        let active_count = raw.connections.len();

        let mut active_records = Vec::with_capacity(active_count);
        for conn in raw.connections {
            let outbound_tag = conn.chains.first().map(String::as_str).unwrap_or("direct");
            let outbound = self
                .labels
                .get(outbound_tag)
                .cloned()
                .unwrap_or_else(|| outbound_tag.to_owned());
            let rule = format_rule(&conn.rule, &conn.rule_payload);
            let process = short_process_name(&conn.metadata.process_path);
            let host = if conn.metadata.host.is_empty() {
                conn.metadata.destination_ip.clone()
            } else {
                conn.metadata.host
            };
            active_records.push(ConnectionRecord {
                id: conn.id,
                host,
                destination_ip: conn.metadata.destination_ip,
                destination_port: conn.metadata.destination_port,
                process,
                rule,
                outbound,
                upload: conn.upload,
                download: conn.download,
                active: true,
            });
        }

        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (up_bps, down_bps) = match guard.last_sample {
            Some((prev_time, prev_up, prev_down)) => {
                let dt = now.duration_since(prev_time).as_secs_f64();
                if dt >= 0.1 {
                    let du = raw.upload_total.saturating_sub(prev_up);
                    let dd = raw.download_total.saturating_sub(prev_down);
                    ((du as f64 / dt) as u64, (dd as f64 / dt) as u64)
                } else {
                    (0, 0)
                }
            }
            None => (0, 0),
        };
        guard.last_sample = Some((now, raw.upload_total, raw.download_total));

        // Mark previously tracked connections inactive, then merge live updates to front.
        for item in &mut guard.history {
            item.active = false;
        }
        for record in active_records {
            if let Some(existing) = guard.history.iter_mut().find(|item| item.id == record.id) {
                *existing = record;
            } else {
                if guard.history.len() >= HISTORY_LIMIT {
                    guard.history.pop_back();
                }
                guard.history.push_front(record);
            }
        }

        let connections = guard.history.iter().cloned().collect();
        Ok(TelemetrySnapshot {
            traffic: TrafficStats {
                up_bps,
                down_bps,
                upload_total: raw.upload_total,
                download_total: raw.download_total,
                active_connections: active_count,
            },
            connections,
        })
    }

    pub async fn switch_selector(&self, selector: &str, outbound_tag: &str) -> Result<()> {
        self.client
            .put(format!("{}/proxies/{selector}", self.base_url))
            .bearer_auth(&self.secret)
            .json(&json!({ "name": outbound_tag }))
            .send()
            .await
            .context("Не удалось переключить профиль на лету")?
            .error_for_status()
            .context("Ядро отклонило переключение профиля")?;
        Ok(())
    }
}

fn format_rule(rule: &str, payload: &str) -> String {
    let rule = rule.trim();
    let payload = payload.trim();
    match (rule.is_empty(), payload.is_empty()) {
        (true, true) => "final".to_owned(),
        (false, true) => rule.to_owned(),
        (true, false) => payload.to_owned(),
        (false, false) => format!("{rule} ({payload})"),
    }
}

fn short_process_name(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .to_owned()
}
