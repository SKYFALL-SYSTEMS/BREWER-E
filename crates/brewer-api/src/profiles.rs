use std::{collections::HashMap, net::IpAddr, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use brewer_core::{Profile, import_profiles};
use brewer_storage::{Location, SavedState, Subscription};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

use crate::{BrewerApi, lock_error};

const MAX_IMPORT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSummary {
    pub id: String,
    pub name: String,
    pub protocol: String,
    pub host: String,
    pub port: u16,
    pub requires_xray: bool,
    pub location: Option<Location>,
}

impl ProfileSummary {
    pub(crate) fn new(profile: &Profile, saved: &SavedState) -> Self {
        Self {
            id: profile.id.clone(),
            name: profile.name.clone(),
            protocol: profile.protocol.clone(),
            host: profile.host.clone(),
            port: profile.port,
            requires_xray: profile.requires_xray(),
            location: saved.locations.get(&profile.id).cloned(),
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionSummary {
    pub id: String,
    pub name: String,
    pub profile_count: usize,
}

impl From<&Subscription> for SubscriptionSummary {
    fn from(subscription: &Subscription) -> Self {
        Self {
            id: subscription.id.clone(),
            name: subscription.name.clone(),
            profile_count: subscription.profile_ids.len(),
        }
    }
}

#[derive(Serialize)]
pub struct ImportResult {
    pub added: usize,
    pub errors: Vec<String>,
}

impl BrewerApi {
    pub async fn import_profiles(&self, input: &str) -> Result<ImportResult> {
        let input = input.trim();
        ensure!(!input.is_empty(), "Вставьте ссылку или список профилей");
        ensure!(
            input.len() <= MAX_IMPORT_BYTES,
            "Список профилей слишком большой"
        );
        let subscription = subscription_url(input);
        let body = match &subscription {
            Some(url) => self.fetch_subscription(url).await?,
            None => input.to_owned(),
        };
        let report = import_profiles(&body);
        if report.profiles.is_empty() {
            return Ok(ImportResult {
                added: 0,
                errors: report.errors,
            });
        }
        self.mutate(|state| {
            let added = match subscription {
                Some(url) => {
                    let id = format!("{:x}", Sha256::digest(url.as_str().as_bytes()));
                    let name = url.host_str().unwrap_or("Подписка").to_owned();
                    replace_subscription(state, id, name, url.into(), report.profiles)
                }
                None => append_profiles(state, report.profiles),
            };
            Ok(ImportResult {
                added,
                errors: report.errors,
            })
        })
    }

    pub async fn refresh_subscription(&self, subscription_id: &str) -> Result<ImportResult> {
        let subscription = {
            let state = self.saved.lock().map_err(|_| lock_error())?;
            state
                .subscriptions
                .iter()
                .find(|subscription| subscription.id == subscription_id)
                .cloned()
                .context("Подписка не найдена")?
        };
        let url = Url::parse(&subscription.url)
            .map_err(|_| anyhow::anyhow!("Некорректный адрес подписки"))?;
        let body = self.fetch_subscription(&url).await?;
        let report = import_profiles(&body);
        if report.profiles.is_empty() {
            return Ok(ImportResult {
                added: 0,
                errors: report.errors,
            });
        }
        self.mutate(|state| {
            ensure!(
                state
                    .subscriptions
                    .iter()
                    .any(|entry| entry.id == subscription.id),
                "Подписка была удалена"
            );
            let added = replace_subscription(
                state,
                subscription.id,
                subscription.name,
                subscription.url,
                report.profiles,
            );
            Ok(ImportResult {
                added,
                errors: report.errors,
            })
        })
    }

    pub fn remove_subscription(&self, subscription_id: &str) -> Result<()> {
        self.mutate(|state| {
            state
                .subscriptions
                .retain(|subscription| subscription.id != subscription_id);
            Ok(())
        })
    }

    pub async fn remove_profile(&self, profile_id: &str) -> Result<()> {
        let _operation = self.operation.lock().await;
        self.ensure_disconnected()?;
        self.mutate(|state| {
            find_profile(state, profile_id)?;
            ensure!(
                !state.rules.iter().any(|rule| matches!(
                    rule.target(),
                    Some(brewer_core::RouteTarget::Profile { id }) if id == profile_id
                ) || matches!(
                    rule.target(),
                    Some(brewer_core::RouteTarget::Chain { profiles }) if profiles.iter().any(|id| id == profile_id)
                )),
                "Профиль используется в группе. Сначала измените маршрут группы"
            );
            if state.settings.selected_profile_id.as_deref() == Some(profile_id) {
                state.settings.selected_profile_id = None;
            }
            if state.settings.chain_profile_ids.iter().any(|id| id == profile_id) {
                state.settings.chain_profile_ids.clear();
            }
            state.profiles.retain(|profile| profile.id != profile_id);
            state.locations.remove(profile_id);
            for subscription in &mut state.subscriptions {
                subscription.profile_ids.retain(|id| id != profile_id);
            }
            Ok(())
        })?;
        let mut tests = self.profile_tests.lock().map_err(|_| lock_error())?;
        tests.results.remove(profile_id);
        tests.errors.remove(profile_id);
        Ok(())
    }

    pub fn set_profile_location(&self, profile_id: &str, location: Option<Location>) -> Result<()> {
        self.mutate(|state| {
            find_profile(state, profile_id)?;
            match location {
                Some(mut location) => {
                    validate_location(&location)?;
                    location.label = location.label.trim().chars().take(120).collect();
                    state.locations.insert(profile_id.to_owned(), location);
                }
                None => {
                    state.locations.remove(profile_id);
                }
            }
            Ok(())
        })
    }

    pub async fn locate_profile(&self, profile_id: &str) -> Result<Location> {
        let (host, port) = {
            let state = self.saved.lock().map_err(|_| lock_error())?;
            let profile = find_profile(&state, profile_id)?;
            (profile.host.clone(), profile.port)
        };
        let ip = resolve_public_ip(&host, port).await?;
        let response = self
            .http()?
            .get(format!("https://ipwho.is/{ip}"))
            .query(&[("fields", "success,latitude,longitude,city,country")])
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(reqwest::Error::without_url)
            .context("Сервис геолокации недоступен")?
            .json::<IpLocation>()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Сервис геолокации вернул непонятный ответ")?;
        ensure!(response.success, "Сервис геолокации не нашёл этот IP");
        let label = [response.city, response.country]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let location = Location {
            latitude: response.latitude.context("Сервис не вернул широту")?,
            longitude: response.longitude.context("Сервис не вернул долготу")?,
            label: if label.is_empty() {
                ip.to_string()
            } else {
                label
            },
        };
        self.set_profile_location(profile_id, Some(location.clone()))?;
        Ok(location)
    }

    /// Detects the user's real origin location via ipwho.is ONLY after explicit consent.
    /// Must be called while disconnected (otherwise ipwho.is would see the VPN exit IP).
    pub async fn detect_origin_location(&self) -> Result<Location> {
        self.ensure_disconnected()?;
        let response = self
            .http()?
            .get("https://ipwho.is/")
            .query(&[("fields", "success,latitude,longitude,city,country")])
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(reqwest::Error::without_url)
            .context("Сервис геолокации недоступен")?
            .json::<IpLocation>()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Сервис геолокации вернул непонятный ответ")?;
        ensure!(response.success, "Не удалось определить ваше местоположение");
        let label = [response.city, response.country]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let location = Location {
            latitude: response.latitude.context("Сервис не вернул широту")?,
            longitude: response.longitude.context("Сервис не вернул долготу")?,
            label: if label.is_empty() {
                "Ваша точка".to_owned()
            } else {
                label
            },
        };
        self.mutate(|state| {
            state.origin_location = Some(location.clone());
            Ok(())
        })?;
        self.changes.send_replace(());
        Ok(location)
    }

    pub async fn auto_locate_missing_profiles(&self, profile_ids: &[String]) {
        for id in profile_ids {
            let needs_loc = self
                .saved
                .lock()
                .ok()
                .is_some_and(|s| !s.locations.contains_key(id));
            if needs_loc {
                let _ = self.locate_profile(id).await;
            }
        }
    }

    async fn fetch_subscription(&self, url: &Url) -> Result<String> {
        let mut response = self
            .http()?
            .get(url.clone())
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(reqwest::Error::without_url)
            .context("Не удалось скачать подписку")?;
        ensure!(
            response
                .content_length()
                .is_none_or(|length| length <= MAX_IMPORT_BYTES as u64),
            "Подписка больше 4 МБ"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Не удалось прочитать подписку")?
        {
            ensure!(
                bytes.len() + chunk.len() <= MAX_IMPORT_BYTES,
                "Подписка больше 4 МБ"
            );
            bytes.extend_from_slice(&chunk);
        }
        String::from_utf8(bytes).context("Подписка должна быть в кодировке UTF-8")
    }
}

pub(crate) fn find_profile<'a>(state: &'a SavedState, id: &str) -> Result<&'a Profile> {
    state
        .profiles
        .iter()
        .find(|profile| profile.id == id)
        .context("Профиль не найден")
}

fn subscription_url(input: &str) -> Option<Url> {
    if input.chars().any(char::is_whitespace) {
        return None;
    }
    let url = Url::parse(input).ok()?;
    let is_web = matches!(url.scheme(), "http" | "https");
    let is_proxy = !url.username().is_empty()
        || url.password().is_some()
        || (url.port().is_some() && url.path() == "/" && url.query().is_none());
    (is_web && !is_proxy).then_some(url)
}

fn append_profiles(state: &mut SavedState, profiles: Vec<Profile>) -> usize {
    let previous_count = state.profiles.len();
    let mut positions: HashMap<_, _> = state
        .profiles
        .iter()
        .enumerate()
        .map(|(index, profile)| (profile.id.clone(), index))
        .collect();
    for profile in profiles {
        if let Some(index) = positions.get(&profile.id).copied() {
            state.profiles[index] = profile;
        } else {
            positions.insert(profile.id.clone(), state.profiles.len());
            state.profiles.push(profile);
        }
    }
    if previous_count == 0 && state.settings.selected_profile_id.is_none() {
        state.settings.selected_profile_id =
            state.profiles.first().map(|profile| profile.id.clone());
    }
    state.profiles.len() - previous_count
}

fn replace_subscription(
    state: &mut SavedState,
    id: String,
    name: String,
    url: String,
    profiles: Vec<Profile>,
) -> usize {
    let mut new_ids: Vec<_> = profiles.iter().map(|profile| profile.id.clone()).collect();
    new_ids.sort_unstable();
    new_ids.dedup();
    let previous = state.subscriptions.iter().position(|entry| entry.id == id);
    if let Some(index) = previous {
        let replacements: HashMap<_, _> = state.subscriptions[index]
            .profile_ids
            .iter()
            .filter(|id| new_ids.binary_search(id).is_err())
            .filter_map(|id| {
                let old = find_profile(state, id).ok()?;
                let mut matching = profiles.iter().filter(|next| {
                    next.protocol == old.protocol
                        && (next.name == old.name
                            || (next.host == old.host && next.port == old.port))
                });
                let first = matching.next()?;
                matching
                    .next()
                    .is_none()
                    .then(|| (old.id.clone(), first.id.clone()))
            })
            .collect();
        migrate_references(state, &replacements);
        state.subscriptions[index].profile_ids = new_ids;
    } else {
        state.subscriptions.push(Subscription {
            id,
            name,
            url,
            profile_ids: new_ids,
        });
    }
    append_profiles(state, profiles)
}

fn migrate_references(state: &mut SavedState, replacements: &HashMap<String, String>) {
    let replace = |id: &mut String| {
        if let Some(new_id) = replacements.get(id) {
            id.clone_from(new_id);
        }
    };
    for id in state.settings.selected_profile_id.iter_mut() {
        replace(id);
    }
    migrate_chain(&mut state.settings.chain_profile_ids, &replace);
    for rule in &mut state.rules {
        for id in rule.profile_id.iter_mut() {
            replace(id);
        }
        migrate_chain(&mut rule.chain_profile_ids, &replace);
    }
    for (old_id, new_id) in replacements {
        if let Some(location) = state.locations.get(old_id).cloned() {
            state.locations.entry(new_id.clone()).or_insert(location);
        }
    }
}

fn migrate_chain(chain: &mut Vec<String>, replace: &impl Fn(&mut String)) {
    let mut next = chain.clone();
    for id in &mut next {
        replace(id);
    }
    // Keep a previously valid chain if two subscription entries collapse to one.
    if next.iter().collect::<std::collections::HashSet<_>>().len() == next.len() {
        *chain = next;
    }
}

#[derive(Deserialize)]
struct IpLocation {
    success: bool,
    latitude: Option<f64>,
    longitude: Option<f64>,
    city: Option<String>,
    country: Option<String>,
}

fn validate_location(location: &Location) -> Result<()> {
    ensure!(
        (-90.0..=90.0).contains(&location.latitude)
            && (-180.0..=180.0).contains(&location.longitude),
        "Координаты должны быть в пределах ±90° и ±180°"
    );
    Ok(())
}

async fn resolve_public_ip(host: &str, port: u16) -> Result<IpAddr> {
    let host = host.trim_matches(['[', ']']);
    let addresses = tokio::time::timeout(
        Duration::from_secs(6),
        tokio::net::lookup_host((host, port)),
    )
    .await
    .context("Поиск адреса сервера занял слишком много времени")?
    .context("Не удалось определить IP сервера")?;
    for address in addresses {
        let ip = address.ip().to_canonical();
        if public_ip(ip) {
            return Ok(ip);
        }
    }
    bail!("У сервера нет публичного IP для геолокации")
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && !ip.is_broadcast()
                && !ip.is_documentation()
                && !matches!(ip.octets(), [0 | 240..=255, ..] | [100, 64..=127, ..])
        }
        IpAddr::V6(ip) => {
            !ip.is_loopback()
                && !ip.is_unicast_link_local()
                && !ip.is_unique_local()
                && !ip.is_unspecified()
                && !ip.is_multicast()
        }
    }
}
