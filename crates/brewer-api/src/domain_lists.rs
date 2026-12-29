use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    net::IpAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use brewer_core::{parse_plain_domain_list, parse_plain_ip_list};
use brewer_storage::{CustomList, CustomListKind, RoutingMode, SavedState};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use url::Url;

use crate::{BrewerApi, lock_error};

const MAX_BYTES: usize = 24 * 1024 * 1024;
const FULL_REGISTRY_URL: &str = "https://antifilter.download/list/domains.lst";

// Only the full registry exceeds the standard 24 MiB ceiling.
fn download_limit(url: &str) -> usize {
    if url == FULL_REGISTRY_URL { 48 * 1024 * 1024 } else { MAX_BYTES }
}

struct CatalogEntry {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    region: &'static str,
    role: &'static str,
    domain_urls: &'static [&'static str],
    ip_urls: &'static [&'static str],
}

const CATALOG: [CatalogEntry; 16] = [
    // === RUSSIA ===
    CatalogEntry {
        id: "ru",
        name: "Россия · Белый (Базовый)",
        description: "Крупные сервисы РФ и российские IP (MetaCubeX)",
        region: "RU",
        role: "whitelist",
        domain_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-ru.json",
        ],
        ip_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geoip/ru.json",
        ],
    },
    CatalogEntry {
        id: "ru-full",
        name: "Россия · Белый (Полный .ru/.рф)",
        description: "Все домены .ru/.рф/.su, госсайты, крупные сервисы и IP РФ",
        region: "RU",
        role: "whitelist",
        domain_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/tld-ru.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-ru.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-gov-ru.json",
        ],
        ip_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geoip/ru.json",
        ],
    },
    CatalogEntry {
        id: "ru-black-lite",
        name: "Россия · Чёрный (Популярные сервисы)",
        description: "YouTube, Discord, AI, Instagram, X и заблокированные сервисы (itdoginfo)",
        region: "RU",
        role: "blacklist",
        domain_urls: &[
            "https://raw.githubusercontent.com/itdoginfo/allow-domains/main/Russia/inside-raw.lst",
        ],
        ip_urls: &[],
    },
    CatalogEntry {
        id: "ru-black-full",
        name: "Россия · Чёрный (Полный реестр)",
        description: "Полный список заблокированных доменов в РФ (Antifilter)",
        region: "RU",
        role: "blacklist",
        domain_urls: &[FULL_REGISTRY_URL],
        ip_urls: &[],
    },
    // === CHINA ===
    CatalogEntry {
        id: "cn",
        name: "Китай · Белый (Базовый)",
        description: "Китайские сервисы, домены .cn и IP Китая (MetaCubeX)",
        region: "CN",
        role: "whitelist",
        domain_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/cn.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/tld-cn.json",
        ],
        ip_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geoip/cn.json",
        ],
    },
    CatalogEntry {
        id: "cn-black-gfw",
        name: "Китай · Чёрный (GFW)",
        description: "Заблокированные в Китае ресурсы (GFW list)",
        region: "CN",
        role: "blacklist",
        domain_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/gfw.json",
        ],
        ip_urls: &[],
    },
    CatalogEntry {
        id: "cn-black-global",
        name: "Китай · Чёрный (Весь зарубежный !CN)",
        description: "Все не-китайские домены (geolocation-!cn)",
        region: "CN",
        role: "blacklist",
        domain_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/geolocation-!cn.json",
        ],
        ip_urls: &[],
    },
    // === IRAN ===
    CatalogEntry {
        id: "ir",
        name: "Иран · Белый (Базовый)",
        description: "Иранские сервисы и IP-подсети Ирана (MetaCubeX)",
        region: "IR",
        role: "whitelist",
        domain_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-ir.json",
        ],
        ip_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geoip/ir.json",
        ],
    },
    CatalogEntry {
        id: "ir-full",
        name: "Иран · Белый (Расширенный)",
        description: "Гос-сайты, банки, внутренние домены Ирана и IP IR",
        region: "IR",
        role: "whitelist",
        domain_urls: &[
            "https://raw.githubusercontent.com/bootmortis/iran-hosted-domains/release/domains.txt",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-gov-ir.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-bank-ir.json",
        ],
        ip_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geoip/ir.json",
        ],
    },
    CatalogEntry {
        id: "ir-black-social",
        name: "Иран · Чёрный (Соцсети и связь)",
        description: "Соцсети, мессенджеры и коммуникации (MetaCubeX)",
        region: "IR",
        role: "blacklist",
        domain_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-social-media-!cn.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-communication.json",
        ],
        ip_urls: &[],
    },
    CatalogEntry {
        id: "ir-black-global",
        name: "Иран · Чёрный (AI, медиа и игры)",
        description: "Нейросети, медиа-платформы и развлечения",
        region: "IR",
        role: "blacklist",
        domain_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-ai-!cn.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-media.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-entertainment.json",
        ],
        ip_urls: &[],
    },
    // === EUROPE ===
    CatalogEntry {
        id: "eu",
        name: "Европа · Белый (DE/NL/FR/GB IP)",
        description: "IP-адреса Германии, Нидерландов, Франции и Великобритании",
        region: "EU",
        role: "whitelist",
        domain_urls: &[],
        ip_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geoip/de.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geoip/nl.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geoip/fr.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geoip/gb.json",
        ],
    },
    CatalogEntry {
        id: "eu-black-media",
        name: "Европа · Чёрный (AI и Стриминг)",
        description: "OpenAI, AI-сервисы, Netflix, Spotify, Disney+, Hulu",
        region: "EU",
        role: "blacklist",
        domain_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/openai.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-ai-!cn.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/netflix.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/spotify.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/disney.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/hulu.json",
        ],
        ip_urls: &[],
    },
    CatalogEntry {
        id: "eu-black-p2p",
        name: "Европа · Чёрный (Трекеры и Медиа)",
        description: "Публичные трекеры, медиа и BBC",
        region: "EU",
        role: "blacklist",
        domain_urls: &[
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-public-tracker.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/category-media.json",
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/bbc.json",
        ],
        ip_urls: &[],
    },
    // === POPULAR APPS (Work in both Whitelist & Blacklist) ===
    CatalogEntry {
        id: "telegram",
        name: "Telegram",
        description: "Домены и IP-сети Telegram",
        region: "APP",
        role: "any",
        domain_urls: &[const_format_geosite!("telegram")],
        ip_urls: &[const_format_geoip!("telegram")],
    },
    CatalogEntry {
        id: "youtube",
        name: "YouTube",
        description: "Домены и CDN YouTube",
        region: "APP",
        role: "any",
        domain_urls: &[const_format_geosite!("youtube")],
        ip_urls: &[],
    },
];

macro_rules! const_format_geosite {
    ($name:literal) => {
        concat!(
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geosite/",
            $name,
            ".json"
        )
    };
}
use const_format_geosite;

macro_rules! const_format_geoip {
    ($name:literal) => {
        concat!(
            "https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/sing/geo/geoip/",
            $name,
            ".json"
        )
    };
}
use const_format_geoip;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainList {
    pub id: String,
    pub name: String,
    pub description: String,
    pub region: &'static str,
    pub role: &'static str,
    pub active: bool,
    pub installed: bool,
    pub compiled: bool,
    pub custom: bool,
    pub kind: &'static str,
    pub url: Option<String>,
}

#[derive(Default)]
pub(crate) struct ResolvedLists {
    pub domains: BTreeMap<String, PathBuf>,
    pub ips: BTreeMap<String, PathBuf>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StringOrList {
    One(String),
    Many(Vec<String>),
}

impl Default for StringOrList {
    fn default() -> Self {
        Self::Many(Vec::new())
    }
}

impl StringOrList {
    fn as_slice(&self) -> &[String] {
        match self {
            Self::One(value) => std::slice::from_ref(value),
            Self::Many(values) => values.as_slice(),
        }
    }
}

#[derive(Deserialize)]
struct Source<T> {
    version: u8,
    rules: Vec<T>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Domains {
    domain: StringOrList,
    domain_suffix: StringOrList,
    domain_keyword: StringOrList,
    domain_regex: StringOrList,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct IpRules {
    ip_cidr: StringOrList,
}

pub(crate) fn list_matches_mode(role: &str, mode: RoutingMode) -> bool {
    match mode {
        RoutingMode::Whitelist => matches!(role, "whitelist" | "any"),
        RoutingMode::Blacklist => matches!(role, "blacklist" | "any"),
    }
}

pub(crate) fn list_role(state: &SavedState, id: &str) -> &'static str {
    if let Some(entry) = CATALOG.iter().find(|e| e.id == id) {
        return entry.role;
    }
    if state.custom_lists.iter().any(|c| c.id == id) {
        return "any";
    }
    "any"
}

impl BrewerApi {
    pub(crate) fn domain_lists(&self, state: &SavedState) -> Vec<DomainList> {
        let mut lists: Vec<DomainList> = CATALOG
            .iter()
            .map(|entry| {
                let has_domains = !entry.domain_urls.is_empty();
                let has_ips = !entry.ip_urls.is_empty();
                let dom_json = self.domain_list_path(entry.id);
                let dom_srs = self.domain_srs_path(entry.id);
                let ip_json = self.ip_list_path(entry.id);
                let ip_srs = self.ip_srs_path(entry.id);

                let dom_ok = !has_domains || dom_json.is_file() || dom_srs.is_file();
                let ip_ok = !has_ips || ip_json.is_file() || ip_srs.is_file();
                let installed = (has_domains || has_ips) && dom_ok && ip_ok;
                let compiled =
                    (!has_domains || dom_srs.is_file()) && (!has_ips || ip_srs.is_file());
                let kind = match (has_domains, has_ips) {
                    (true, true) => "domains+ips",
                    (true, false) => "domains",
                    (false, true) => "ips",
                    (false, false) => "domains",
                };

                DomainList {
                    id: entry.id.to_owned(),
                    name: entry.name.to_owned(),
                    description: entry.description.to_owned(),
                    region: entry.region,
                    role: entry.role,
                    active: state.settings.active_list_ids.iter().any(|x| x == entry.id),
                    installed,
                    compiled,
                    custom: false,
                    kind,
                    url: None,
                }
            })
            .collect();

        for custom in &state.custom_lists {
            let (json_path, srs_path) = match custom.kind {
                CustomListKind::Domains => (
                    self.domain_list_path(&custom.id),
                    self.domain_srs_path(&custom.id),
                ),
                CustomListKind::Ips => (
                    self.ip_list_path(&custom.id),
                    self.ip_srs_path(&custom.id),
                ),
            };
            lists.push(DomainList {
                id: custom.id.clone(),
                name: custom.name.clone(),
                description: "Пользовательский URL-список".to_owned(),
                region: "CUSTOM",
                role: "any",
                active: state.settings.active_list_ids.iter().any(|x| x == &custom.id),
                installed: json_path.is_file() || srs_path.is_file(),
                compiled: srs_path.is_file(),
                custom: true,
                kind: match custom.kind {
                    CustomListKind::Domains => "domains",
                    CustomListKind::Ips => "ips",
                },
                url: Some(custom.url.clone()),
            });
        }
        lists
    }

    pub(crate) fn is_list_installed(&self, state: &SavedState, id: &str) -> bool {
        self.domain_lists(state)
            .into_iter()
            .find(|l| l.id == id)
            .is_some_and(|l| l.installed)
    }

    fn domain_list_path(&self, id: &str) -> PathBuf {
        self.domain_list_dir.join(format!("{id}.json"))
    }

    fn domain_srs_path(&self, id: &str) -> PathBuf {
        self.domain_list_dir.join(format!("{id}.srs"))
    }

    fn ip_list_path(&self, id: &str) -> PathBuf {
        self.domain_list_dir.join(format!("{id}-ip.json"))
    }

    fn ip_srs_path(&self, id: &str) -> PathBuf {
        self.domain_list_dir.join(format!("{id}-ip.srs"))
    }

    fn best_rule_set_path(json: PathBuf, srs: PathBuf) -> Option<PathBuf> {
        if srs.is_file() {
            if !json.is_file() {
                return Some(srs);
            }
            let srs_mtime = srs.metadata().and_then(|m| m.modified()).ok();
            let json_mtime = json.metadata().and_then(|m| m.modified()).ok();
            if srs_mtime.is_some() && srs_mtime >= json_mtime {
                return Some(srs);
            }
        }
        json.is_file().then_some(json)
    }

    pub(crate) fn resolve_domain_lists(
        &self,
        state: &SavedState,
        ids: &[String],
    ) -> Result<ResolvedLists> {
        let mut resolved = ResolvedLists::default();
        for id in ids {
            if let Some(entry) = CATALOG.iter().find(|entry| entry.id == id) {
                if !entry.domain_urls.is_empty() {
                    let dom_path = Self::best_rule_set_path(
                        self.domain_list_path(entry.id),
                        self.domain_srs_path(entry.id),
                    )
                    .with_context(|| format!("Сначала загрузите список «{}»", entry.name))?;
                    resolved
                        .domains
                        .insert(format!("list-{}", entry.id), dom_path);
                }
                if !entry.ip_urls.is_empty() {
                    let ip_path = Self::best_rule_set_path(
                        self.ip_list_path(entry.id),
                        self.ip_srs_path(entry.id),
                    )
                    .with_context(|| format!("Сначала загрузите список «{}»", entry.name))?;
                    resolved
                        .ips
                        .insert(format!("list-{}-ip", entry.id), ip_path);
                }
                continue;
            }
            if let Some(custom) = state.custom_lists.iter().find(|c| &c.id == id) {
                match custom.kind {
                    CustomListKind::Domains => {
                        let path = Self::best_rule_set_path(
                            self.domain_list_path(&custom.id),
                            self.domain_srs_path(&custom.id),
                        )
                        .with_context(|| format!("Сначала загрузите список «{}»", custom.name))?;
                        resolved.domains.insert(format!("list-{}", custom.id), path);
                    }
                    CustomListKind::Ips => {
                        let path = Self::best_rule_set_path(
                            self.ip_list_path(&custom.id),
                            self.ip_srs_path(&custom.id),
                        )
                        .with_context(|| format!("Сначала загрузите список «{}»", custom.name))?;
                        resolved.ips.insert(format!("list-{}-ip", custom.id), path);
                    }
                }
                continue;
            }
            anyhow::bail!("Неизвестный список доменов: {id}");
        }
        Ok(resolved)
    }

    pub async fn add_custom_list(
        &self,
        name: String,
        url: String,
        kind: CustomListKind,
    ) -> Result<CustomList> {
        let name = name.trim().chars().take(80).collect::<String>();
        ensure!(!name.is_empty(), "Укажите название пользовательского списка");
        let parsed = Url::parse(url.trim()).context("Некорректный URL списка")?;
        ensure!(
            matches!(parsed.scheme(), "http" | "https"),
            "URL списка должен использовать HTTP или HTTPS"
        );
        let url_str = parsed.to_string();
        let digest = Sha256::digest(url_str.as_bytes());
        let id = format!("custom-{:016x}", u64::from_be_bytes(digest[..8].try_into().unwrap()));
        let entry = CustomList {
            id: id.clone(),
            name,
            url: url_str,
            kind,
        };
        self.mutate(|state| {
            if let Some(existing) = state.custom_lists.iter_mut().find(|c| c.id == entry.id) {
                *existing = entry.clone();
            } else {
                state.custom_lists.push(entry.clone());
            }
            Ok(())
        })?;
        self.download_domain_list(&id).await?;
        Ok(entry)
    }

    pub async fn remove_custom_list(&self, id: &str) -> Result<()> {
        let _operation = self.operation.lock().await;
        self.mutate(|state| {
            ensure!(
                !state
                    .rules
                    .iter()
                    .any(|rule| rule.domain_lists.iter().any(|list_id| list_id == id)),
                "Список используется в группе. Сначала уберите его из правил"
            );
            state.settings.active_list_ids.retain(|x| x != id);
            state.custom_lists.retain(|c| c.id != id);
            Ok(())
        })?;
        for path in [
            self.domain_list_path(id),
            self.domain_srs_path(id),
            self.ip_list_path(id),
            self.ip_srs_path(id),
        ] {
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }

    pub async fn refresh_all_domain_lists(&self) -> Result<usize> {
        let ids: Vec<String> = {
            let state = self.saved.lock().map_err(|_| lock_error())?;
            self.domain_lists(&state)
                .into_iter()
                .filter(|item| item.installed || item.custom)
                .map(|item| item.id)
                .collect()
        };
        let mut updated = 0usize;
        for id in ids {
            self.download_domain_list(&id).await?;
            updated += 1;
        }
        Ok(updated)
    }

    pub async fn download_domain_list(&self, id: &str) -> Result<()> {
        if let Some(entry) = CATALOG.iter().find(|entry| entry.id == id) {
            let domain_bytes = if entry.domain_urls.is_empty() {
                None
            } else {
                let mut chunks = Vec::with_capacity(entry.domain_urls.len());
                for url in entry.domain_urls {
                    let raw = self.fetch_rule_set(url, entry.name).await?;
                    chunks.push(normalize_custom_domain_bytes(&raw)?);
                }
                if chunks.len() == 1 { chunks.pop() } else { Some(merge_domain_rule_sets(&chunks)?) }
            };

            let ip_bytes = if entry.ip_urls.is_empty() {
                None
            } else {
                let mut chunks = Vec::with_capacity(entry.ip_urls.len());
                for url in entry.ip_urls {
                    let raw = self.fetch_rule_set(url, entry.name).await?;
                    chunks.push(normalize_custom_ip_bytes(&raw)?);
                }
                Some(merge_ip_rule_sets(&chunks)?)
            };

            let dom_json = self.domain_list_path(entry.id);
            let dom_srs = self.domain_srs_path(entry.id);
            let ip_json = self.ip_list_path(entry.id);
            let ip_srs = self.ip_srs_path(entry.id);
            {
                let _operation = self.operation.lock().await;
                std::fs::create_dir_all(&self.domain_list_dir)?;
                if let Some(bytes) = domain_bytes.as_deref() {
                    persist_atomic(&self.domain_list_dir, &dom_json, bytes)?;
                }
                if let Some(bytes) = ip_bytes.as_deref() {
                    persist_atomic(&self.domain_list_dir, &ip_json, bytes)?;
                }
            }
            if domain_bytes.is_some() {
                let _ = self.compile_rule_set_file(&dom_json, &dom_srs).await;
            }
            if ip_bytes.is_some() {
                let _ = self.compile_rule_set_file(&ip_json, &ip_srs).await;
            }
            return Ok(());
        }

        let custom = {
            let state = self.saved.lock().map_err(|_| lock_error())?;
            state
                .custom_lists
                .iter()
                .find(|c| c.id == id)
                .cloned()
                .context("Неизвестный список доменов")?
        };
        let raw = self.fetch_rule_set(&custom.url, &custom.name).await?;
        let (normalized, json_path, srs_path) = match custom.kind {
            CustomListKind::Domains => {
                let bytes = normalize_custom_domain_bytes(&raw)?;
                (
                    bytes,
                    self.domain_list_path(&custom.id),
                    self.domain_srs_path(&custom.id),
                )
            }
            CustomListKind::Ips => {
                let bytes = normalize_custom_ip_bytes(&raw)?;
                (
                    bytes,
                    self.ip_list_path(&custom.id),
                    self.ip_srs_path(&custom.id),
                )
            }
        };
        {
            let _operation = self.operation.lock().await;
            std::fs::create_dir_all(&self.domain_list_dir)?;
            persist_atomic(&self.domain_list_dir, &json_path, &normalized)?;
        }
        let _ = self.compile_rule_set_file(&json_path, &srs_path).await;
        Ok(())
    }

    pub(crate) async fn ensure_compiled_rule_sets(&self, ids: &[String]) {
        let state = match self.saved.lock() {
            Ok(s) => s.clone(),
            Err(_) => return,
        };
        for id in ids {
            if let Some(entry) = CATALOG.iter().find(|e| e.id == id) {
                if !entry.domain_urls.is_empty() {
                    self.compile_if_needed(
                        &self.domain_list_path(entry.id),
                        &self.domain_srs_path(entry.id),
                    )
                    .await;
                }
                if !entry.ip_urls.is_empty() {
                    self.compile_if_needed(
                        &self.ip_list_path(entry.id),
                        &self.ip_srs_path(entry.id),
                    )
                    .await;
                }
            } else if let Some(custom) = state.custom_lists.iter().find(|c| &c.id == id) {
                match custom.kind {
                    CustomListKind::Domains => {
                        self.compile_if_needed(
                            &self.domain_list_path(&custom.id),
                            &self.domain_srs_path(&custom.id),
                        )
                        .await;
                    }
                    CustomListKind::Ips => {
                        self.compile_if_needed(
                            &self.ip_list_path(&custom.id),
                            &self.ip_srs_path(&custom.id),
                        )
                        .await;
                    }
                }
            }
        }
    }

    async fn compile_if_needed(&self, json_path: &Path, srs_path: &Path) {
        if !json_path.is_file() {
            return;
        }
        let up_to_date = srs_path.is_file()
            && srs_path
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                >= json_path.metadata().and_then(|m| m.modified()).ok();
        if !up_to_date {
            let _ = self.compile_rule_set_file(json_path, srs_path).await;
        }
    }

    async fn fetch_rule_set(&self, url: &str, name: &str) -> Result<Vec<u8>> {
        let request = self.http()?.get(url);
        let request = if url == FULL_REGISTRY_URL {
            request.timeout(std::time::Duration::from_secs(180))
        } else {
            request
        };
        let mut response = request
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(reqwest::Error::without_url)
            .with_context(|| format!("Не удалось загрузить список «{name}»"))?;
        ensure!(
            response
                .content_length()
                .is_none_or(|length| length <= download_limit(url) as u64),
            "Список слишком большой"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            ensure!(
                bytes.len() + chunk.len() <= download_limit(url),
                "Список слишком большой"
            );
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

fn merge_domain_rule_sets(chunks: &[Vec<u8>]) -> Result<Vec<u8>> {
    if chunks.len() == 1 {
        return Ok(chunks[0].clone());
    }
    let mut domains = BTreeSet::new();
    let mut suffixes = BTreeSet::new();
    let mut keywords = BTreeSet::new();
    let mut regexes = BTreeSet::new();

    for raw in chunks {
        let src: Source<Domains> = serde_json::from_slice(raw)?;
        for rule in src.rules {
            domains.extend(rule.domain.as_slice().iter().cloned());
            suffixes.extend(rule.domain_suffix.as_slice().iter().cloned());
            keywords.extend(rule.domain_keyword.as_slice().iter().cloned());
            regexes.extend(rule.domain_regex.as_slice().iter().cloned());
        }
    }

    let mut rule = serde_json::Map::new();
    if !domains.is_empty() {
        rule.insert("domain".into(), json!(domains.into_iter().collect::<Vec<_>>()));
    }
    if !suffixes.is_empty() {
        rule.insert(
            "domain_suffix".into(),
            json!(suffixes.into_iter().collect::<Vec<_>>()),
        );
    }
    if !keywords.is_empty() {
        rule.insert(
            "domain_keyword".into(),
            json!(keywords.into_iter().collect::<Vec<_>>()),
        );
    }
    if !regexes.is_empty() {
        rule.insert(
            "domain_regex".into(),
            json!(regexes.into_iter().collect::<Vec<_>>()),
        );
    }

    let merged = json!({
        "version": 2,
        "rules": [rule],
    });
    serde_json::to_vec(&merged).context("Не удалось объединить списки доменов")
}

fn merge_ip_rule_sets(chunks: &[Vec<u8>]) -> Result<Vec<u8>> {
    if chunks.len() == 1 {
        return Ok(chunks[0].clone());
    }
    let mut cidrs = BTreeSet::new();
    for raw in chunks {
        let src: Source<IpRules> = serde_json::from_slice(raw)?;
        for rule in src.rules {
            cidrs.extend(rule.ip_cidr.as_slice().iter().cloned());
        }
    }
    let merged = json!({
        "version": 2,
        "rules": [{
            "ip_cidr": cidrs.into_iter().collect::<Vec<_>>(),
        }],
    });
    serde_json::to_vec(&merged).context("Не удалось объединить списки IP-адресов")
}

fn normalize_custom_domain_bytes(raw: &[u8]) -> Result<Vec<u8>> {
    if validate_domain_rule_set(raw).is_ok() {
        return Ok(raw.to_vec());
    }
    let text = std::str::from_utf8(raw).context("Список должен быть в кодировке UTF-8")?;
    let json = parse_plain_domain_list(text)
        .context("Список не похож ни на JSON sing-box, ни на текстовый список доменов")?;
    serde_json::to_vec(&json).context("Не удалось подготовить JSON списка доменов")
}

fn normalize_custom_ip_bytes(raw: &[u8]) -> Result<Vec<u8>> {
    if validate_ip_rule_set(raw).is_ok() {
        return Ok(raw.to_vec());
    }
    let text = std::str::from_utf8(raw).context("Список должен быть в кодировке UTF-8")?;
    let json = parse_plain_ip_list(text)
        .context("Список не похож ни на JSON sing-box, ни на текстовый список IP/CIDR")?;
    serde_json::to_vec(&json).context("Не удалось подготовить JSON списка IP-адресов")
}

fn persist_atomic(directory: &Path, destination: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(destination).map_err(|error| error.error)?;
    Ok(())
}

fn validate_domain_rule_set(bytes: &[u8]) -> Result<()> {
    let source: Source<Domains> = serde_json::from_slice(bytes)
        .context("Не удалось прочитать список доменов sing-box")?;
    ensure!(
        (1..=3).contains(&source.version)
            && !source.rules.is_empty()
            && source.rules.iter().all(|rule| {
                let mut values = rule
                    .domain
                    .as_slice()
                    .iter()
                    .chain(rule.domain_suffix.as_slice())
                    .chain(rule.domain_keyword.as_slice())
                    .chain(rule.domain_regex.as_slice())
                    .peekable();
                values.peek().is_some() && values.all(|value| !value.trim().is_empty())
            }),
        "Список доменов имеет неподдерживаемый формат"
    );
    Ok(())
}

fn validate_ip_rule_set(bytes: &[u8]) -> Result<()> {
    let source: Source<IpRules> = serde_json::from_slice(bytes)
        .context("Не удалось прочитать список IP-адресов sing-box")?;
    ensure!(
        (1..=3).contains(&source.version)
            && !source.rules.is_empty()
            && source.rules.iter().all(|rule| {
                let cidrs = rule.ip_cidr.as_slice();
                !cidrs.is_empty() && cidrs.iter().all(|cidr| is_valid_cidr(cidr))
            }),
        "Список IP-адресов имеет неподдерживаемый формат"
    );
    Ok(())
}

fn is_valid_cidr(value: &str) -> bool {
    let Some((address, prefix)) = value.trim().split_once('/') else {
        return false;
    };
    let Ok(ip) = address.parse::<IpAddr>() else {
        return false;
    };
    let Ok(bits) = prefix.parse::<u8>() else {
        return false;
    };
    match ip {
        IpAddr::V4(_) => bits <= 32,
        IpAddr::V6(_) => bits <= 128,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_single_string_and_array_domain_fields() {
        let youtube_like = br#"{
            "version": 2,
            "rules": [{
                "domain": "yt3.googleusercontent.com",
                "domain_suffix": ["youtube.com", "youtu.be"],
                "domain_keyword": "googlevideo",
                "domain_regex": "^r[0-9]+\\.googlevideo\\.com$"
            }]
        }"#;
        validate_domain_rule_set(youtube_like).expect("valid sing-box Listable domain rule-set");
    }

    #[test]
    fn normalizes_plain_text_antizapret_and_hosts_lists() {
        let plain = b"# AntiZapret sample\n||instagram.com^\n*.discord.gg\n0.0.0.0 ads.example.test\n";
        let bytes = normalize_custom_domain_bytes(plain).expect("plain domains");
        validate_domain_rule_set(&bytes).expect("valid normalized json");
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("instagram.com"));
        assert!(text.contains("discord.gg"));
        assert!(text.contains("ads.example.test"));
    }

    #[test]
    fn rejects_unknown_or_empty_domain_rule_sets() {
        let unknown = br#"{"version": 2, "rules": [{"process_name": "evil.exe"}]}"#;
        assert!(validate_domain_rule_set(unknown).is_err());

        let empty = br#"{"version": 2, "rules": [{}]}"#;
        assert!(validate_domain_rule_set(empty).is_err());
    }

    #[test]
    fn validates_ipv4_and_ipv6_cidr_rule_sets() {
        let valid = br#"{
            "version": 2,
            "rules": [{"ip_cidr": ["91.108.4.0/22", "2001:b28:f23d::/48"]}]
        }"#;
        validate_ip_rule_set(valid).expect("valid CIDR list");

        let plain = b"# IPs\n149.154.160.0/20\n91.108.56.130\n";
        let norm = normalize_custom_ip_bytes(plain).expect("plain ips");
        validate_ip_rule_set(&norm).expect("valid normalized ip json");

        let invalid = br#"{"version": 2, "rules": [{"ip_cidr": ["149.154.160.0/33"]}]}"#;
        assert!(validate_ip_rule_set(invalid).is_err());
    }

    #[test]
    fn merges_multiple_domain_rule_sets_and_resolves_ip_only_catalog_entries() {
        let a = br#"{"version": 2, "rules": [{"domain_suffix": ["example.ru", "shared.ru"]}]}"#;
        let b = br#"{"version": 2, "rules": [{"domain_suffix": ["shared.ru", "gov.ru"]}]}"#;
        let merged = merge_domain_rule_sets(&[a.to_vec(), b.to_vec()]).expect("merged");
        validate_domain_rule_set(&merged).expect("valid merged");
        let text = String::from_utf8(merged).unwrap();
        assert!(text.contains("example.ru"));
        assert!(text.contains("gov.ru"));

        let temp = tempfile::tempdir().expect("tempdir");
        let api = BrewerApi::new(temp.path().to_path_buf()).expect("api");
        std::fs::create_dir_all(&api.domain_list_dir).unwrap();
        std::fs::write(
            api.ip_list_path("eu"),
            br#"{"version":2,"rules":[{"ip_cidr":["1.1.1.0/24"]}]}"#,
        )
        .unwrap();
        let state = SavedState::default();
        assert!(api.is_list_installed(&state, "eu"));
        let resolved = api
            .resolve_domain_lists(&state, &["eu".to_owned()])
            .expect("resolve eu ip-only");
        assert!(resolved.domains.is_empty());
        assert!(resolved.ips.contains_key("list-eu-ip"));
    }
}

#[test]
fn only_full_registry_has_larger_limit() {
    assert_eq!(download_limit(FULL_REGISTRY_URL), 48 * 1024 * 1024);
    assert_eq!(download_limit("https://example.org/domains.lst"), MAX_BYTES);
}
