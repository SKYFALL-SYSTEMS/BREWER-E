use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Host;
use uuid::Uuid;

use crate::{CoreError, Profile};

const MIXED_IN: &str = "mixed-in";
const TUN_IN: &str = "tun-in";
const DNS_LOCAL: &str = "dns-local";
pub const DIRECT_KEY: &str = "direct";
pub const DEFAULT_SELECTOR: &str = "default-select";

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionMode {
    #[default]
    Proxy,
    Tun,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RouteTarget {
    #[default]
    Direct,
    Block,
    Profile {
        id: String,
    },
    Chain {
        profiles: Vec<String>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct RouteRule {
    pub name: String,
    pub target: RouteTarget,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub processes: Vec<String>,
    #[serde(default)]
    pub domain_lists: BTreeMap<String, std::path::PathBuf>,
    #[serde(default)]
    pub ip_lists: BTreeMap<String, std::path::PathBuf>,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

fn enabled_by_default() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ClashApiConfig {
    pub port: u16,
    pub secret: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PlanOptions {
    pub mode: ConnectionMode,
    pub mixed_port: u16,
    pub xray_enabled: bool,
    pub bypass_lan: bool,
    #[serde(default = "enabled_by_default")]
    pub direct_ipv6: bool,
    pub default_route: RouteTarget,
    pub rules: Vec<RouteRule>,
    #[serde(default)]
    pub clash_api: Option<ClashApiConfig>,
    #[serde(default)]
    pub hot_switch_profiles: Vec<String>,
}

pub struct ConnectionPlan {
    pub sing_box: Value,
    pub xray: Option<Value>,
    pub ready_ports: Vec<u16>,
    pub selector_map: BTreeMap<String, String>,
    pub outbound_labels: BTreeMap<String, String>,
}

/// Abstracts loopback port allocation so `brewer-core` planning can stay 100% pure in tests.
pub trait PortAllocator {
    fn next_port(&mut self) -> Result<u16, CoreError>;
}

pub struct SystemPortAllocator {
    excluded: HashSet<u16>,
    reservations: Vec<TcpListener>,
}

impl SystemPortAllocator {
    pub fn new(excluded: impl IntoIterator<Item = u16>) -> Self {
        Self {
            excluded: excluded.into_iter().collect(),
            reservations: Vec::new(),
        }
    }
}

impl PortAllocator for SystemPortAllocator {
    fn next_port(&mut self) -> Result<u16, CoreError> {
        loop {
            let socket =
                TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(CoreError::BridgePort)?;
            let port = socket.local_addr().map_err(CoreError::BridgePort)?.port();
            self.reservations.push(socket);
            if self.excluded.insert(port) {
                return Ok(port);
            }
        }
    }
}

pub fn connection_plan(
    profiles: &[Profile],
    mode: ConnectionMode,
    mixed_port: u16,
    xray_enabled: bool,
) -> Result<ConnectionPlan, CoreError> {
    let profile = profiles.first().ok_or(CoreError::NoProfile)?;
    let mut allocator = SystemPortAllocator::new([mixed_port]);
    build_plan(
        profiles,
        &PlanOptions {
            mode,
            mixed_port,
            xray_enabled,
            bypass_lan: false,
            direct_ipv6: true,
            default_route: RouteTarget::Profile {
                id: profile.id.clone(),
            },
            rules: Vec::new(),
            clash_api: None,
            hot_switch_profiles: Vec::new(),
        },
        true,
        &mut allocator,
    )
}

pub fn active_profile_ids(options: &PlanOptions) -> Vec<&str> {
    let targets = std::iter::once(&options.default_route).chain(
        options
            .rules
            .iter()
            .filter(|rule| group_applies(rule))
            .map(|rule| &rule.target),
    );
    let mut ids = Vec::new();
    let mut known = HashSet::new();
    for target in targets {
        let profiles = match target {
            RouteTarget::Profile { id } => std::slice::from_ref(id),
            RouteTarget::Chain { profiles } => profiles.as_slice(),
            RouteTarget::Direct | RouteTarget::Block => &[],
        };
        for id in profiles {
            if known.insert(id.as_str()) {
                ids.push(id.as_str());
            }
        }
    }
    ids
}

pub fn routed_connection_plan(
    profiles: &[Profile],
    options: &PlanOptions,
) -> Result<ConnectionPlan, CoreError> {
    let mut excluded = vec![options.mixed_port];
    if let Some(api) = &options.clash_api {
        excluded.push(api.port);
    }
    let mut allocator = SystemPortAllocator::new(excluded);
    build_plan(profiles, options, false, &mut allocator)
}

pub fn routed_connection_plan_with_ports(
    profiles: &[Profile],
    options: &PlanOptions,
    allocator: &mut impl PortAllocator,
) -> Result<ConnectionPlan, CoreError> {
    build_plan(profiles, options, false, allocator)
}

fn build_plan(
    profiles: &[Profile],
    options: &PlanOptions,
    isolated_probe: bool,
    allocator: &mut impl PortAllocator,
) -> Result<ConnectionPlan, CoreError> {
    if options.mixed_port == 0 {
        return Err(CoreError::InvalidLocalPort);
    }
    let tun = options.mode == ConnectionMode::Tun;
    let mut plan = PlanBuilder::new(profiles, options, tun || isolated_probe, allocator);
    let default = plan.target(&options.default_route)?;
    let user_inbounds = if tun {
        vec![MIXED_IN, TUN_IN]
    } else {
        vec![MIXED_IN]
    };

    let mut route_rules = vec![
        // Explicit HTTP/SOCKS destinations are already authoritative. TLS sniffing
        // sees an ECH outer hostname, which can differ from that destination.
        json!({
            "type": "logical", "mode": "or",
            "rules": [{"ip_version": 4}, {"ip_version": 6}],
            "action": "sniff"
        }),
        json!({"protocol": "dns", "action": "hijack-dns"}),
    ];
    if options.bypass_lan {
        route_rules.push(json!({"ip_is_private": true, "action": "route", "outbound": DIRECT_KEY}));
    }
    let mut dns_rules = vec![];
    let mut dns_servers = DnsServers::new();
    let mut rule_set_files = BTreeMap::new();
    for group in options.rules.iter().filter(|rule| group_applies(rule)) {
        let mut predicates = Vec::new();
        let domains = group
            .domains
            .iter()
            .filter(|entry| !entry.trim().is_empty())
            .map(|entry| normalize_domain(entry))
            .collect::<Result<Vec<_>, _>>()?;
        let processes = group
            .processes
            .iter()
            .filter(|entry| !entry.trim().is_empty())
            .map(|entry| process_match(entry))
            .collect::<Result<Vec<_>, _>>()?;
        let target = plan.target(&group.target)?;
        let suppressed_queries = suppressed_dns_queries(&target, options.direct_ipv6);
        if !domains.is_empty() {
            let suffixes: Vec<_> = domains
                .iter()
                .flat_map(|domain| [domain.clone(), format!("{domain}.")])
                .collect();
            predicates.push(json!({"domain_suffix": suffixes}));
            if tun && target != Target::Block {
                // Keep the original hostname available for TUN routing of these domains,
                // and avoid unroutable AAAA answers on direct rules over IPv4-only networks.
                dns_rules.push(json!({
                    "inbound": [TUN_IN], "domain_suffix": domains,
                    "query_type": suppressed_queries, "action": "predefined", "rcode": "NOERROR",
                }));
            }
            let mut rule = json!({"domain_suffix": domains});
            set_dns_action(&mut rule, &target, &mut dns_servers);
            dns_rules.push(rule);
        }
        if !processes.is_empty() {
            predicates.push(json!({"process_path_regex": processes}));
        }
        if !group.domain_lists.is_empty() || !group.ip_lists.is_empty() {
            rule_set_files.extend(group.domain_lists.iter());
            rule_set_files.extend(group.ip_lists.iter());
            let route_tags: Vec<_> = group
                .domain_lists
                .keys()
                .chain(group.ip_lists.keys())
                .collect();
            predicates.push(json!({"rule_set": route_tags}));
            if !group.domain_lists.is_empty() {
                let domain_tags: Vec<_> = group.domain_lists.keys().collect();
                if tun && target != Target::Block {
                    dns_rules.push(json!({
                        "inbound": [TUN_IN], "rule_set": domain_tags,
                        "query_type": suppressed_queries, "action": "predefined", "rcode": "NOERROR",
                    }));
                }
                let mut rule = json!({"rule_set": domain_tags});
                set_dns_action(&mut rule, &target, &mut dns_servers);
                dns_rules.push(rule);
            }
        }

        let mut rule = if predicates.len() == 1 {
            predicates.pop().expect("one matching predicate")
        } else {
            json!({"type": "logical", "mode": "or", "rules": predicates})
        };
        target.set_route_action(&mut rule);
        route_rules.push(rule);
    }

    // Optional hot-switch selector for the default route when clash_api is enabled
    // and the default route is a non-Xray VPN profile (keep Direct and Xray defaults clean).
    let default_requires_xray = match &options.default_route {
        RouteTarget::Profile { id } => plan
            .profiles
            .get(id.as_str())
            .is_some_and(|p| p.requires_xray()),
        _ => false,
    };
    let mut selector_map = BTreeMap::new();
    let effective_default = if options.clash_api.is_some()
        && !options.hot_switch_profiles.is_empty()
        && !default_requires_xray
        && matches!(&options.default_route, RouteTarget::Profile { .. })
        && let Target::Outbound(default_tag) = &default
    {
        let mut selector_outbounds: Vec<String> = Vec::new();
        let mut seen_tags = HashSet::new();

        // Always include the current default outbound first.
        seen_tags.insert(default_tag.clone());
        selector_outbounds.push(default_tag.clone());
        match &options.default_route {
            RouteTarget::Direct => {
                selector_map.insert(DIRECT_KEY.to_owned(), DIRECT_KEY.to_owned());
            }
            RouteTarget::Profile { id } => {
                selector_map.insert(id.clone(), default_tag.clone());
            }
            RouteTarget::Chain { .. } => {}
            RouteTarget::Block => unreachable!(),
        }

        // Add additional non-Xray (or already-provisioned) hot-switchable profiles.
        for id in &options.hot_switch_profiles {
            if selector_outbounds.len() >= 64 {
                break;
            }
            if selector_map.contains_key(id) {
                continue;
            }
            let Some(&profile) = plan.profiles.get(id.as_str()) else {
                continue;
            };
            // Avoid spinning up extra Xray loopback bridges for non-active profiles.
            if profile.requires_xray() {
                continue;
            }
            if let Ok(Target::Outbound(tag)) = plan.target(&RouteTarget::Profile { id: id.clone() })
            {
                if seen_tags.insert(tag.clone()) {
                    selector_outbounds.push(tag.clone());
                }
                selector_map.insert(id.clone(), tag);
            }
        }

        // Always allow hot-switching to Direct as well.
        if seen_tags.insert(DIRECT_KEY.to_owned()) {
            selector_outbounds.push(DIRECT_KEY.to_owned());
        }
        selector_map
            .entry(DIRECT_KEY.to_owned())
            .or_insert_with(|| DIRECT_KEY.to_owned());

        if selector_outbounds.len() > 1 {
            plan.outbounds.push(json!({
                "type": "selector",
                "tag": DEFAULT_SELECTOR,
                "outbounds": selector_outbounds,
                "default": default_tag,
            }));
            Target::Outbound(DEFAULT_SELECTOR.to_owned())
        } else {
            selector_map.clear();
            default.clone()
        }
    } else {
        default.clone()
    };

    let final_dns = if effective_default == Target::Block {
        dns_rules.push(json!({"inbound": user_inbounds, "action": "reject"}));
        DNS_LOCAL.to_owned()
    } else {
        if tun
            && !options.direct_ipv6
            && default == Target::Outbound(DIRECT_KEY.to_owned())
            && effective_default == default
        {
            dns_rules.push(json!({
                "inbound": [TUN_IN], "query_type": ["AAAA"],
                "action": "predefined", "rcode": "NOERROR",
            }));
        }
        dns_servers.for_target(&effective_default)
    };
    let final_route = match effective_default {
        Target::Outbound(tag) => tag,
        Target::Block => {
            route_rules.push(json!({"inbound": user_inbounds, "action": "reject"}));
            DIRECT_KEY.to_owned()
        }
    };

    if !plan.reverse_inbound_tags.is_empty() {
        dns_rules.insert(
            0,
            json!({
                "inbound": plan.reverse_inbound_tags,
                "action": "route",
                "server": DNS_LOCAL,
            }),
        );
    }

    plan.bridge_rules.append(&mut route_rules);
    let mut inbounds = vec![mixed_inbound(MIXED_IN, options.mixed_port)];
    if tun {
        inbounds.push(json!({
            "type": "tun",
            "tag": TUN_IN,
            "address": ["172.31.253.1/30", "fd75:6272:6577:100::1/126"],
            "interface_name": "BREWER-E-TUN",
            "auto_route": true,
            "strict_route": true,
            "mtu": 1500,
        }));
    }
    inbounds.append(&mut plan.reverse_inbounds);
    let xray = (!plan.xray_inbounds.is_empty()).then(|| {
        json!({
            "log": {"loglevel": "warning"},
            "inbounds": plan.xray_inbounds,
            "outbounds": plan.xray_outbounds,
            "routing": {
                "domainStrategy": "AsIs",
                "rules": plan.xray_rules,
            }
        })
    });
    let rule_sets: Vec<_> = rule_set_files
        .into_iter()
        .map(|(tag, path)| {
            let format = rule_set_format(path);
            json!({"type": "local", "tag": tag, "format": format, "path": path})
        })
        .collect();

    let mut sing_box = json!({
        "log": {"level": "info", "timestamp": false},
        "inbounds": inbounds,
        "outbounds": plan.outbounds,
        "dns": {
            "servers": dns_servers.servers,
            "rules": dns_rules,
            "final": final_dns,
            "reverse_mapping": tun,
        },
        "route": {
            "rules": plan.bridge_rules,
            "rule_set": rule_sets,
            "final": final_route,
            "auto_detect_interface": true,
            "default_domain_resolver": DNS_LOCAL,
        }
    });
    let mut ready_ports = vec![options.mixed_port];
    ready_ports.extend(plan.reverse_ports);
    if let Some(api) = &options.clash_api {
        sing_box["experimental"] = json!({
            "clash_api": {
                "external_controller": format!("127.0.0.1:{}", api.port),
                "secret": api.secret,
            }
        });
        ready_ports.push(api.port);
    }

    Ok(ConnectionPlan {
        sing_box,
        xray,
        ready_ports,
        selector_map,
        outbound_labels: plan.outbound_labels,
    })
}

fn rule_set_format(path: &Path) -> &'static str {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("srs"))
    {
        "binary"
    } else {
        "source"
    }
}

fn suppressed_dns_queries(target: &Target, direct_ipv6: bool) -> &'static [&'static str] {
    if !direct_ipv6 && matches!(target, Target::Outbound(outbound) if outbound == DIRECT_KEY) {
        &["HTTPS", "SVCB", "AAAA"]
    } else {
        &["HTTPS", "SVCB"]
    }
}

fn group_applies(rule: &RouteRule) -> bool {
    rule.enabled
        && (!rule.domain_lists.is_empty()
            || !rule.ip_lists.is_empty()
            || rule
                .domains
                .iter()
                .chain(&rule.processes)
                .any(|entry| !entry.trim().is_empty()))
}

fn normalize_domain(entry: &str) -> Result<String, CoreError> {
    let entry = entry.trim().trim_start_matches("*.").trim_matches('.');
    if entry.is_empty()
        || entry
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '\\' | ':' | '@' | '*'))
    {
        return Err(CoreError::InvalidDomain);
    }
    match Host::parse(entry) {
        Ok(Host::Domain(domain)) if !domain.is_empty() => Ok(domain.to_ascii_lowercase()),
        _ => Err(CoreError::InvalidDomain),
    }
}

fn process_match(entry: &str) -> Result<String, CoreError> {
    let entry = entry.trim().trim_matches('"');
    if entry.is_empty() || entry.chars().any(char::is_control) {
        return Err(CoreError::InvalidProcess);
    }
    let segments = entry
        .split(['\\', '/'])
        .map(regex_syntax::escape)
        .collect::<Vec<_>>();
    let pattern = segments.join(r"[/\\]");
    if segments.len() == 1 {
        Ok(format!(r"(?i)(?:^|[/\\]){pattern}$"))
    } else {
        Ok(format!(r"(?i)^{pattern}$"))
    }
}

fn mixed_inbound(tag: &str, port: u16) -> Value {
    json!({"type": "mixed", "tag": tag, "listen": "127.0.0.1", "listen_port": port})
}

#[derive(Clone, PartialEq, Eq)]
enum Target {
    Outbound(String),
    Block,
}

impl Target {
    fn set_route_action(&self, rule: &mut Value) {
        match self {
            Self::Outbound(tag) => {
                rule["action"] = json!("route");
                rule["outbound"] = json!(tag);
            }
            Self::Block => {
                rule["action"] = json!("reject");
            }
        }
    }
}

struct DnsServers {
    servers: Vec<Value>,
    dns_for_outbound: HashMap<String, String>,
}

impl DnsServers {
    fn new() -> Self {
        Self {
            servers: vec![json!({"type": "local", "tag": DNS_LOCAL})],
            dns_for_outbound: HashMap::new(),
        }
    }

    fn for_target(&mut self, target: &Target) -> String {
        let Target::Outbound(outbound) = target else {
            return DNS_LOCAL.to_owned();
        };
        if outbound == DIRECT_KEY {
            return DNS_LOCAL.to_owned();
        }
        self.dns_for_outbound
            .entry(outbound.clone())
            .or_insert_with(|| {
                let tag = format!("dns-{outbound}");
                self.servers.push(json!({
                    "type": "https",
                    "tag": tag,
                    "server": "1.1.1.1",
                    "path": "/dns-query",
                    "tls": {"enabled": true, "server_name": "cloudflare-dns.com"},
                    "detour": outbound,
                }));
                tag
            })
            .clone()
    }
}

fn set_dns_action(rule: &mut Value, target: &Target, resolvers: &mut DnsServers) {
    if *target == Target::Block {
        rule["action"] = json!("reject");
    } else {
        rule["action"] = json!("route");
        rule["server"] = json!(resolvers.for_target(target));
    }
}

struct PlanBuilder<'a, A: PortAllocator> {
    profiles: HashMap<&'a str, &'a Profile>,
    options: &'a PlanOptions,
    bind_xray_upstream: bool,
    tags: HashMap<RouteTarget, String>,
    outbound_labels: BTreeMap<String, String>,
    outbounds: Vec<Value>,
    reverse_inbounds: Vec<Value>,
    reverse_inbound_tags: Vec<String>,
    reverse_ports: Vec<u16>,
    bridge_rules: Vec<Value>,
    xray_inbounds: Vec<Value>,
    xray_outbounds: Vec<Value>,
    xray_rules: Vec<Value>,
    allocator: &'a mut A,
}

impl<'a, A: PortAllocator> PlanBuilder<'a, A> {
    fn new(
        profiles: &'a [Profile],
        options: &'a PlanOptions,
        bind_xray_upstream: bool,
        allocator: &'a mut A,
    ) -> Self {
        let mut outbound_labels = BTreeMap::new();
        outbound_labels.insert(DIRECT_KEY.to_owned(), "Напрямую".to_owned());
        Self {
            profiles: profiles
                .iter()
                .map(|profile| (profile.id.as_str(), profile))
                .collect(),
            options,
            bind_xray_upstream,
            tags: HashMap::new(),
            outbound_labels,
            outbounds: vec![json!({"type": DIRECT_KEY, "tag": DIRECT_KEY})],
            reverse_inbounds: Vec::new(),
            reverse_inbound_tags: Vec::new(),
            reverse_ports: Vec::new(),
            bridge_rules: Vec::new(),
            xray_inbounds: Vec::new(),
            xray_outbounds: Vec::new(),
            xray_rules: Vec::new(),
            allocator,
        }
    }

    fn target(&mut self, target: &RouteTarget) -> Result<Target, CoreError> {
        let ids = match target {
            RouteTarget::Direct => return Ok(Target::Outbound(DIRECT_KEY.into())),
            RouteTarget::Block => return Ok(Target::Block),
            RouteTarget::Profile { id } => std::slice::from_ref(id),
            RouteTarget::Chain { profiles } => {
                let distinct = profiles.iter().collect::<HashSet<_>>();
                if !(2..=3).contains(&profiles.len()) || profiles.len() != distinct.len() {
                    return Err(CoreError::InvalidChain);
                }
                profiles.as_slice()
            }
        };
        if let Some(tag) = self.tags.get(target) {
            return Ok(Target::Outbound(tag.clone()));
        }

        let route_index = self.tags.len() + 1;
        let mut previous = None;
        let mut chain_names = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            let profile = self
                .profiles
                .get(id.as_str())
                .copied()
                .ok_or(CoreError::UnknownProfile)?;
            if previous.is_some() && matches!(profile.protocol.as_str(), "hysteria2" | "tuic") {
                return Err(CoreError::InvalidChain);
            }
            let tag = format!("proxy-{route_index}-{}", index + 1);
            self.add_outbound(profile, &tag, previous.as_deref())?;
            chain_names.push(profile.name.as_str());
            self.outbound_labels
                .insert(tag.clone(), chain_names.join(" → "));
            previous = Some(tag);
        }
        let tag = previous.ok_or(CoreError::InvalidChain)?;
        self.tags.insert(target.clone(), tag.clone());
        Ok(Target::Outbound(tag))
    }

    fn add_outbound(
        &mut self,
        profile: &Profile,
        tag: &str,
        previous: Option<&str>,
    ) -> Result<(), CoreError> {
        if profile.requires_xray() {
            // Saved profiles may cache pre-26.12 settings. Rebuild from the original
            // outbound so upgrading does not require reimporting or rewriting profiles.
            let outbound = crate::import::xray_outbound(&profile.outbound)?;
            return self.add_xray(outbound, tag, previous);
        }
        let mut outbound = profile.outbound.clone();
        outbound["tag"] = json!(tag);
        if let Some(detour) = previous {
            outbound["detour"] = json!(detour);
        }
        self.outbounds.push(outbound);
        Ok(())
    }

    fn add_xray(
        &mut self,
        mut outbound: Value,
        tag: &str,
        previous: Option<&str>,
    ) -> Result<(), CoreError> {
        if !self.options.xray_enabled {
            return Err(CoreError::XrayDisabled);
        }
        let loopback_port = self.allocator.next_port()?;
        let user = "brewer";
        let password = Uuid::new_v4().simple().to_string();
        let inbound_tag = format!("xray-{tag}");
        self.xray_inbounds.push(json!({
            "tag": inbound_tag, "listen": "127.0.0.1", "port": loopback_port, "protocol": "socks",
            "settings": {"auth": "password", "accounts": [{"user": user, "pass": password}], "udp": true},
            "sniffing": {"enabled": false}
        }));
        self.xray_rules
            .push(json!({"type": "field", "inboundTag": [inbound_tag], "outboundTag": tag}));
        self.outbounds.push(json!({
            "type": "socks", "version": "5", "tag": tag, "server": "127.0.0.1", "server_port": loopback_port,
            "username": user, "password": password,
        }));

        outbound["tag"] = json!(tag);
        // Bind our own TUN and isolated probes to the physical network through sing-box.
        let detour = previous.or_else(|| self.bind_xray_upstream.then_some(DIRECT_KEY));
        if let Some(detour) = detour {
            let reverse_port = self.allocator.next_port()?;
            let reverse = format!("reverse-{tag}");
            let mut reverse_inbound = mixed_inbound(&reverse, reverse_port);
            reverse_inbound["users"] = json!([{"username": user, "password": password}]);
            self.reverse_inbounds.push(reverse_inbound);
            self.reverse_inbound_tags.push(reverse.clone());
            self.reverse_ports.push(reverse_port);
            self.bridge_rules
                .push(json!({"inbound": [reverse], "action": "route", "outbound": detour}));
            self.xray_outbounds.push(json!({
                "tag": reverse,
                "protocol": "socks",
                "settings": {
                    "address": "127.0.0.1",
                    "port": reverse_port,
                    "user": user,
                    "pass": password,
                }
            }));
            let stream = &mut outbound["streamSettings"];
            merge_dialer_proxy(stream, &reverse);
            if let Some(download) = stream
                .get_mut("xhttpSettings")
                .and_then(|settings| settings.get_mut("extra"))
                .and_then(|extra| extra.get_mut("downloadSettings"))
                .and_then(Value::as_object_mut)
            {
                // Use the same protected exit for the optional separate download connection.
                let dl_val = download
                    .entry("sockopt".to_owned())
                    .or_insert_with(|| json!({}));
                if let Some(sockopt) = dl_val.as_object_mut() {
                    sockopt.insert("dialerProxy".to_owned(), json!(reverse));
                } else {
                    *dl_val = json!({"dialerProxy": reverse});
                }
            }
        }
        self.xray_outbounds.push(outbound);
        Ok(())
    }
}

fn merge_dialer_proxy(stream: &mut Value, reverse_tag: &str) {
    if let Some(stream_obj) = stream.as_object_mut() {
        let sockopt_val = stream_obj
            .entry("sockopt".to_owned())
            .or_insert_with(|| json!({}));
        if let Some(sockopt) = sockopt_val.as_object_mut() {
            sockopt.insert("dialerProxy".to_owned(), json!(reverse_tag));
        } else {
            *sockopt_val = json!({"dialerProxy": reverse_tag});
        }
    }
}
