mod import;
mod lists;
mod plan;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

pub use import::{ImportReport, import_profiles};
pub use lists::{parse_plain_domain_list, parse_plain_ip_list};
pub use plan::{
    ClashApiConfig, ConnectionMode, ConnectionPlan, DEFAULT_SELECTOR, DIRECT_KEY, PlanOptions,
    PortAllocator, RouteRule, RouteTarget, SystemPortAllocator, active_profile_ids,
    connection_plan, routed_connection_plan, routed_connection_plan_with_ports,
};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub protocol: String,
    pub host: String,
    pub port: u16,
    outbound: Value,
    xray: Option<Value>,
}

impl Profile {
    pub fn requires_xray(&self) -> bool {
        self.xray.is_some()
    }
}

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("Некорректный адрес или порт сервера")]
    Endpoint,
    #[error("Некорректные данные подключения")]
    Malformed,
    #[error("Отсутствуют данные авторизации")]
    MissingCredentials,
    #[error("Протокол не поддерживается")]
    Protocol,
    #[error("Транспорт или его параметры не поддерживаются")]
    Transport,
    #[error("Импорт системных параметров и путей к файлам запрещён")]
    LocalConfiguration,
    #[error("Для выбранного маршрута требуется Xray")]
    XrayDisabled,
    #[error("Профиль маршрута не найден")]
    UnknownProfile,
    #[error("Выберите подключение")]
    NoProfile,
    #[error("Цепочка должна содержать 2–3 разных подключения; UDP допустим на первом узле")]
    InvalidChain,
    #[error("В правиле маршрута указан некорректный домен")]
    InvalidDomain,
    #[error("В правиле маршрута указан некорректный путь к приложению")]
    InvalidProcess,
    #[error("Укажите ненулевой порт локального прокси")]
    InvalidLocalPort,
    #[error("Не удалось выделить порт локального моста")]
    BridgePort(#[source] std::io::Error),
}
