mod backup;

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use brewer_core::{ConnectionMode, Profile, RouteTarget};
use serde::{Deserialize, Serialize};

pub use backup::{export_backup, import_backup};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingMode {
    #[default]
    Whitelist,
    Blacklist,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub mode: ConnectionMode,
    pub port: u16,
    pub xray_enabled: bool,
    pub selected_profile_id: Option<String>,
    pub bypass_lan: bool,
    pub system_proxy: bool,
    pub autostart: bool,
    pub auto_connect: bool,
    pub kill_switch: bool,
    pub share_origin_location: bool,
    pub daemon_prompt_dismissed: bool,
    #[serde(default = "default_true")]
    pub routing_enabled: bool,
    pub routing_mode: RoutingMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_list_ids: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub chain_profile_ids: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: ConnectionMode::Proxy,
            port: 2088,
            xray_enabled: true,
            selected_profile_id: None,
            bypass_lan: true,
            system_proxy: false,
            autostart: false,
            auto_connect: false,
            kill_switch: false,
            share_origin_location: false,
            daemon_prompt_dismissed: false,
            routing_enabled: true,
            routing_mode: RoutingMode::Whitelist,
            active_list_ids: Vec::new(),
            chain_profile_ids: Vec::new(),
        }
    }
}

impl Settings {
    pub fn default_route(&self) -> RouteTarget {
        if !self.chain_profile_ids.is_empty() {
            return RouteTarget::Chain {
                profiles: self.chain_profile_ids.clone(),
            };
        }
        self.selected_profile_id
            .as_ref()
            .map_or(RouteTarget::Direct, |id| RouteTarget::Profile {
                id: id.clone(),
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleAction {
    Profile,
    Direct,
    Block,
    Chain,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub domains: Vec<String>,
    pub processes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domain_lists: Vec<String>,
    pub profile_id: Option<String>,
    pub action: RuleAction,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chain_profile_ids: Vec<String>,
}

impl Rule {
    pub fn target(&self) -> Option<RouteTarget> {
        Some(match self.action {
            RuleAction::Profile => RouteTarget::Profile {
                id: self.profile_id.clone()?,
            },
            RuleAction::Direct => RouteTarget::Direct,
            RuleAction::Block => RouteTarget::Block,
            RuleAction::Chain => RouteTarget::Chain {
                profiles: self.chain_profile_ids.clone(),
            },
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomListKind {
    Domains,
    Ips,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomList {
    pub id: String,
    pub name: String,
    pub url: String,
    pub kind: CustomListKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Location {
    pub latitude: f64,
    pub longitude: f64,
    pub label: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Subscription {
    pub id: String,
    pub name: String,
    pub url: String,
    pub profile_ids: Vec<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedState {
    pub profiles: Vec<Profile>,
    pub settings: Settings,
    pub rules: Vec<Rule>,
    pub locations: BTreeMap<String, Location>,
    pub origin_location: Option<Location>,
    pub subscriptions: Vec<Subscription>,
    pub custom_lists: Vec<CustomList>,
}

pub struct StateStore {
    path: PathBuf,
}

impl StateStore {
    pub fn new(directory: &Path) -> Self {
        Self {
            path: directory.join("state.v1"),
        }
    }

    pub fn load(&self) -> Result<SavedState> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(SavedState::default());
            }
            Err(error) => return Err(error).context("Не удалось прочитать настройки"),
        };
        let plaintext = protection::decrypt(&bytes).context("Не удалось открыть настройки")?;
        serde_json::from_slice(&plaintext).context("Не удалось прочитать формат настроек")
    }

    pub fn save(&self, state: &SavedState) -> Result<()> {
        let directory = self.path.parent().context("Нет каталога настроек")?;
        let plaintext = serde_json::to_vec(state).context("Не удалось подготовить настройки")?;
        let encrypted = protection::encrypt(&plaintext).context("Не удалось защитить настройки")?;
        fs::create_dir_all(directory).context("Не удалось создать каталог настроек")?;
        let mut temporary = tempfile::NamedTempFile::new_in(directory)
            .context("Нет доступа к каталогу настроек")?;
        temporary
            .write_all(&encrypted)
            .context("Не удалось записать настройки")?;
        temporary
            .as_file()
            .sync_all()
            .context("Не удалось сохранить настройки на диск")?;
        temporary
            .persist(&self.path)
            .map_err(|error| error.error)
            .context("Не удалось заменить файл настроек")?;
        Ok(())
    }
}

#[cfg(windows)]
mod protection {
    use std::{io, ptr, slice};

    use anyhow::Result;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };

    fn transform(data: &[u8], encrypt: bool) -> Result<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len().try_into()?,
            pbData: data.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        // DPAPI reads the input and allocates the output with LocalAlloc.
        unsafe {
            let success = if encrypt {
                CryptProtectData(
                    &input,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            };
            if success == 0 {
                return Err(io::Error::last_os_error().into());
            }
            let bytes = if output.cbData == 0 {
                Vec::new()
            } else {
                slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec()
            };
            LocalFree(output.pbData.cast());
            Ok(bytes)
        }
    }

    pub fn encrypt(data: &[u8]) -> Result<Vec<u8>> {
        transform(data, true)
    }

    pub fn decrypt(data: &[u8]) -> Result<Vec<u8>> {
        transform(data, false)
    }
}

#[cfg(not(windows))]
mod protection {
    use anyhow::Result;

    pub fn encrypt(data: &[u8]) -> Result<Vec<u8>> {
        Ok(data.to_vec())
    }

    pub fn decrypt(data: &[u8]) -> Result<Vec<u8>> {
        Ok(data.to_vec())
    }
}
