use std::collections::{BTreeMap, HashMap, HashSet};

use base64::{
    Engine,
    engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD},
};
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use url::{Host, Url};

use crate::{CoreError, Profile};

#[derive(Default)]
pub struct ImportReport {
    pub profiles: Vec<Profile>,
    pub errors: Vec<String>,
}

pub fn import_profiles(input: &str) -> ImportReport {
    let mut report = ImportReport::default();
    let body = input.trim().trim_start_matches('\u{feff}').trim();
    if body.is_empty() || body.len() > 8_000_000 {
        report
            .errors
            .push("Вставьте данные подписки объёмом до 8 МБ".into());
        return report;
    }

    let decoded = if !body.starts_with(['{', '[']) && !body.contains("://") {
        let Ok(text) = decode64(body) else {
            report
                .errors
                .push("Ожидаются ссылки или список outbounds sing-box".into());
            return report;
        };
        Some(text)
    } else {
        None
    };
    let body = decoded.as_deref().unwrap_or(body).trim();
    let mut seen = HashSet::new();
    if body.starts_with(['{', '[']) {
        let Ok(mut document) = serde_json::from_str::<Value>(body) else {
            report
                .errors
                .push("Не удалось прочитать JSON подписки".into());
            return report;
        };
        if document.is_object() {
            document = document["outbounds"].take();
        }
        let Some(list) = document.as_array_mut() else {
            report
                .errors
                .push("Ожидается список outbounds sing-box".into());
            return report;
        };
        for (index, item) in list.iter_mut().enumerate() {
            if matches!(
                item["type"].as_str(),
                Some("direct" | "block" | "dns" | "selector" | "urltest")
            ) {
                continue;
            }
            let name = item["tag"].as_str().unwrap_or_default().to_owned();
            push_result(
                &mut report,
                &mut seen,
                index,
                make_profile(&name, item.take()),
            );
        }
    } else {
        for (index, line) in body.lines().enumerate() {
            let line = line.trim();
            if !line.is_empty() && !line.starts_with('#') {
                push_result(&mut report, &mut seen, index, parse_link(line));
            }
        }
    }

    if report.profiles.is_empty() && report.errors.is_empty() {
        report.errors.push("Данные не содержат подключений".into());
    }
    report
}

fn push_result(
    report: &mut ImportReport,
    seen: &mut HashSet<String>,
    index: usize,
    result: Result<Profile, CoreError>,
) {
    match result {
        Ok(profile) if seen.insert(profile.id.clone()) => report.profiles.push(profile),
        Ok(_) => {}
        Err(error) => report
            .errors
            .push(format!("Запись {} — {error}", index + 1)),
    }
}

fn decode64(input: &str) -> Result<String, CoreError> {
    let compact: String = input.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let compact = compact.trim_end_matches('=');
    let data = STANDARD_NO_PAD
        .decode(compact)
        .or_else(|_| URL_SAFE_NO_PAD.decode(compact))
        .map_err(|_| CoreError::Malformed)?;
    String::from_utf8(data).map_err(|_| CoreError::Malformed)
}

fn unescape(input: &str) -> Result<String, CoreError> {
    percent_decode_str(input)
        .decode_utf8()
        .map(|text| text.into_owned())
        .map_err(|_| CoreError::Malformed)
}

fn parse_link(line: &str) -> Result<Profile, CoreError> {
    let (scheme, value) = line.split_once("://").ok_or(CoreError::Malformed)?;
    match scheme.to_ascii_lowercase().as_str() {
        "vmess" if !value.contains('@') => parse_vmess(value),
        "ss" => parse_shadowsocks(value),
        _ => parse_standard_url(line),
    }
}

fn parse_vmess(input: &str) -> Result<Profile, CoreError> {
    let (body, fragment) = input.split_once('#').unwrap_or((input, ""));
    let document: Value =
        serde_json::from_str(&decode64(&unescape(body)?)?).map_err(|_| CoreError::Malformed)?;
    let field = |key: &str| document[key].as_str().unwrap_or_default();
    let host = field("add");
    let alter_id = if document["aid"].is_null() || document["aid"].as_str() == Some("") {
        0
    } else {
        parse_number(&document["aid"]).ok_or(CoreError::Malformed)?
    };
    let mut outbound = json!({
        "type": "vmess",
        "server": host,
        "server_port": parse_number(&document["port"]).ok_or(CoreError::Endpoint)?,
        "uuid": field("id"),
        "security": fallback(field("scy"), "auto"),
        "alter_id": alter_id
    });
    if field("tls") == "tls" {
        outbound["tls"] = json!({
            "enabled": true,
            "server_name": fallback(field("sni"), fallback(field("host"), host))
        });
        if !field("fp").is_empty() {
            outbound["tls"]["utls"] = json!({"enabled": true, "fingerprint": field("fp")});
        }
        if !field("alpn").is_empty() {
            outbound["tls"]["alpn"] = json!(field("alpn").split(',').collect::<Vec<_>>());
        }
    }
    let extra = match &document["extra"] {
        Value::Null => None,
        Value::String(text) => Some(parse_extra(text)?),
        value => Some(value.clone()),
    };
    if let Some(transport) = transport(
        field("net"),
        field("host"),
        field("path"),
        field("path"),
        field("mode"),
        extra,
    )? {
        outbound["transport"] = transport;
    }
    if !matches!(field("type"), "" | "none" | "auto") {
        return Err(CoreError::Transport);
    }
    make_profile(fallback(&unescape(fragment)?, field("ps")), outbound)
}

fn parse_shadowsocks(input: &str) -> Result<Profile, CoreError> {
    let (body, fragment) = input.split_once('#').unwrap_or((input, ""));
    let body = if body.contains('@') {
        body.to_owned()
    } else {
        decode64(&unescape(body)?)?
    };
    let (user_info, endpoint) = body.rsplit_once('@').ok_or(CoreError::MissingCredentials)?;
    let endpoint = Url::parse(&format!("ss://{endpoint}")).map_err(|_| CoreError::Endpoint)?;
    if endpoint.query_pairs().any(|(key, _)| key == "plugin") {
        return Err(CoreError::Transport);
    }
    let user_info = unescape(user_info)?;
    let keys = if user_info.contains(':') {
        user_info
    } else {
        decode64(&user_info)?
    };
    let (method, password) = keys.split_once(':').ok_or(CoreError::MissingCredentials)?;
    make_profile(
        &unescape(fragment)?,
        json!({
            "type": "shadowsocks",
            "server": endpoint.host_str().ok_or(CoreError::Endpoint)?,
            "server_port": endpoint.port().ok_or(CoreError::Endpoint)?,
            "method": method,
            "password": password
        }),
    )
}

fn parse_standard_url(line: &str) -> Result<Profile, CoreError> {
    let url = Url::parse(line).map_err(|_| CoreError::Malformed)?;
    let protocol = match url.scheme() {
        "hy2" => "hysteria2",
        "socks5" => "socks",
        "https" => "http",
        protocol => protocol,
    };
    if !matches!(
        protocol,
        "vless" | "vmess" | "trojan" | "hysteria2" | "tuic" | "socks" | "http"
    ) {
        return Err(CoreError::Protocol);
    }
    let host = url.host_str().ok_or(CoreError::Endpoint)?;
    let default_port = match url.scheme() {
        "http" => 80,
        "socks5" | "socks" => 1080,
        _ => 443,
    };
    let mut outbound = json!({
        "type": protocol, "server": host, "server_port": url.port().unwrap_or(default_port)
    });
    let user = unescape(url.username())?;
    let password = url
        .password()
        .map(unescape)
        .transpose()?
        .unwrap_or_default();
    let query: HashMap<_, _> = url.query_pairs().collect();
    let q = |key: &str| {
        query
            .get(key)
            .map(|value| value.as_ref())
            .unwrap_or_default()
    };

    match protocol {
        "vless" | "vmess" | "tuic" => {
            outbound["uuid"] = json!(user);
        }
        "trojan" | "hysteria2" => {
            outbound["password"] = if password.is_empty() {
                json!(user)
            } else {
                json!(format!("{user}:{password}"))
            };
        }
        "socks" | "http" => {
            if !matches!(url.path(), "" | "/") {
                return Err(CoreError::Malformed);
            }
            if !user.is_empty() {
                outbound["username"] = json!(user);
                outbound["password"] = json!(password);
            }
        }
        _ => unreachable!(),
    }
    if protocol == "vless" && !q("flow").is_empty() {
        outbound["flow"] = json!(q("flow"));
    }
    if protocol == "vless" && !matches!(q("encryption"), "" | "none") {
        if !matches!(q("type"), "xhttp" | "splithttp") {
            return Err(CoreError::Transport);
        }
        outbound["encryption"] = json!(q("encryption"));
    }
    if protocol == "vmess" {
        outbound["security"] = json!(fallback(q("scy"), "auto"));
        outbound["alter_id"] = json!(0);
    }
    if protocol == "tuic" {
        outbound["password"] = json!(password);
        outbound["congestion_control"] = json!(fallback(q("congestion_control"), "cubic"));
    }
    if protocol == "hysteria2" && !q("obfs").is_empty() {
        outbound["obfs"] = json!({"type": q("obfs"), "password": q("obfs-password")});
    }

    let security = q("security");
    if !matches!(security, "" | "none" | "tls" | "reality") {
        return Err(CoreError::Transport);
    }
    if matches!(security, "tls" | "reality")
        || url.scheme() == "https"
        || matches!(protocol, "trojan" | "hysteria2" | "tuic")
    {
        let tls = &mut outbound["tls"];
        *tls = json!({
            "enabled": true,
            "server_name": fallback(q("sni"), fallback(q("peer"), host.trim_matches(['[', ']'])))
        });
        if matches!(q("insecure"), "1" | "true") || matches!(q("allowInsecure"), "1" | "true") {
            tls["insecure"] = json!(true);
        }
        if !q("alpn").is_empty() {
            tls["alpn"] = json!(q("alpn").split(',').map(str::trim).collect::<Vec<_>>());
        }
        if security == "reality" || !q("fp").is_empty() {
            tls["utls"] = json!({"enabled": true, "fingerprint": fallback(q("fp"), "chrome")});
        }
        if security == "reality" {
            if q("pbk").is_empty() {
                return Err(CoreError::MissingCredentials);
            }
            tls["reality"] = json!({"enabled": true, "public_key": q("pbk"), "short_id": q("sid")});
            if !q("spx").is_empty() && matches!(q("type"), "xhttp" | "splithttp") {
                tls["reality"]["spider_x"] = json!(q("spx"));
            }
        }
    }
    let extra = (!q("extra").is_empty())
        .then(|| parse_extra(q("extra")))
        .transpose()?;
    if let Some(transport) = transport(
        q("type"),
        q("host"),
        q("path"),
        q("serviceName"),
        q("mode"),
        extra,
    )? {
        outbound["transport"] = transport;
    }
    if !matches!(q("headerType"), "" | "none") {
        return Err(CoreError::Transport);
    }

    make_profile(&unescape(url.fragment().unwrap_or_default())?, outbound)
}

fn fallback<'a>(value: &'a str, default: &'a str) -> &'a str {
    if value.is_empty() { default } else { value }
}

fn parse_extra(input: &str) -> Result<Value, CoreError> {
    serde_json::from_str(input)
        .or_else(|_| serde_json::from_str(&decode64(input).unwrap_or_default()))
        .map_err(|_| CoreError::Transport)
}

fn transport(
    kind: &str,
    host: &str,
    path: &str,
    service: &str,
    mode: &str,
    extra: Option<Value>,
) -> Result<Option<Value>, CoreError> {
    let path = fallback(path, "/");
    let transport = match kind {
        "" | "tcp" | "raw" => return Ok(None),
        "ws" | "httpupgrade" => {
            let mut transport = json!({"type": kind, "path": path});
            if !host.is_empty() {
                if kind == "ws" {
                    transport["headers"] = json!({"Host": host});
                } else {
                    transport["host"] = json!(host);
                }
            }
            transport
        }
        "http" | "h2" => {
            let hosts: Vec<_> = host
                .split(',')
                .map(str::trim)
                .filter(|host| !host.is_empty())
                .collect();
            json!({"type": "http", "host": hosts, "path": path})
        }
        "grpc" => json!({"type": "grpc", "service_name": service}),
        "quic" => json!({"type": "quic"}),
        "xhttp" | "splithttp" => {
            let mut transport = json!({"type": "xhttp", "host": host, "path": path, "mode": fallback(mode, "auto")});
            if let Some(extra) = extra {
                transport["extra"] = extra;
            }
            transport
        }
        _ => return Err(CoreError::Transport),
    };
    Ok(Some(transport))
}

fn parse_number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn make_profile(name: &str, mut outbound: Value) -> Result<Profile, CoreError> {
    let fields = outbound.as_object_mut().ok_or(CoreError::Malformed)?;
    fields.remove("tag");
    let protocol = fields
        .get("type")
        .and_then(Value::as_str)
        .ok_or(CoreError::Protocol)?
        .to_owned();
    if !matches!(
        protocol.as_str(),
        "vless" | "vmess" | "trojan" | "shadowsocks" | "hysteria2" | "tuic" | "socks" | "http"
    ) {
        return Err(CoreError::Protocol);
    }
    let host = fields
        .get("server")
        .and_then(Value::as_str)
        .ok_or(CoreError::Endpoint)?;
    let host = Host::parse(&format_host(host)).map_err(|_| CoreError::Endpoint)?;
    let host = match host {
        Host::Domain(host) => host.trim_end_matches('.').to_ascii_lowercase(),
        Host::Ipv4(host) => host.to_string(),
        Host::Ipv6(host) => host.to_string(),
    };
    if host.is_empty() {
        return Err(CoreError::Endpoint);
    }
    let port = fields
        .get("server_port")
        .and_then(parse_number)
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0)
        .ok_or(CoreError::Endpoint)?;
    if let Some(transport) = fields.get_mut("transport") {
        let kind = transport["type"].as_str().ok_or(CoreError::Transport)?;
        match kind {
            "splithttp" => transport["type"] = json!("xhttp"),
            "ws" | "httpupgrade" | "http" | "grpc" | "quic" | "xhttp" => {}
            _ => return Err(CoreError::Transport),
        }
    }
    fields.insert("server".into(), json!(&host));
    fields.insert("server_port".into(), json!(port));
    guard_import(&outbound, false)?;
    require_credentials(&protocol, &outbound)?;
    let xray = (outbound["transport"]["type"] == "xhttp")
        .then(|| xray_outbound(&outbound))
        .transpose()?;

    let mut hasher = Sha256::new();
    hash_config(&mut hasher, &outbound)?;
    let digest = hasher.finalize();
    let id = format!(
        "p-{:032x}",
        u128::from_be_bytes(digest[..16].try_into().expect("SHA-256 prefix"))
    );
    let name = name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect::<String>();
    Ok(Profile {
        id,
        name: if name.is_empty() { host.clone() } else { name },
        protocol,
        host,
        port,
        outbound,
        xray,
    })
}

fn format_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

fn require_credentials(protocol: &str, fields: &Value) -> Result<(), CoreError> {
    let string_present = |key: &str| fields[key].as_str().is_some_and(|value| !value.is_empty());
    let valid = match protocol {
        "vless" | "vmess" => string_present("uuid"),
        "tuic" => string_present("uuid") && string_present("password"),
        "trojan" | "hysteria2" => string_present("password"),
        "shadowsocks" => string_present("method") && string_present("password"),
        _ => true,
    };
    if valid {
        Ok(())
    } else {
        Err(CoreError::MissingCredentials)
    }
}

fn hash_config(hasher: &mut Sha256, config: &Value) -> Result<(), CoreError> {
    // The identity must be independent of JSON insertion order and profile labels.
    match config {
        Value::Object(object) => {
            hasher.update(b"{");
            for (key, value) in object.iter().collect::<BTreeMap<_, _>>() {
                hasher.update(serde_json::to_vec(key).map_err(|_| CoreError::Malformed)?);
                hasher.update(b":");
                hash_config(hasher, value)?;
                hasher.update(b",");
            }
            hasher.update(b"}");
        }
        Value::Array(array) => {
            hasher.update(b"[");
            for value in array {
                hash_config(hasher, value)?;
                hasher.update(b",");
            }
            hasher.update(b"]");
        }
        value => hasher.update(serde_json::to_vec(value).map_err(|_| CoreError::Malformed)?),
    }
    Ok(())
}

fn guard_import(data: &Value, transport: bool) -> Result<(), CoreError> {
    match data {
        Value::Object(fields) => {
            for (key, value) in fields {
                let lower = key.to_ascii_lowercase();
                if lower.ends_with("_path")
                    || lower.ends_with("file")
                    || lower.ends_with("filepath")
                    || matches!(
                        lower.as_str(),
                        "certificate"
                            | "certificates"
                            | "key"
                            | "detour"
                            | "bind_interface"
                            | "inet4_bind_address"
                            | "inet6_bind_address"
                            | "routing_mark"
                            | "domain_resolver"
                            | "sockopt"
                            | "dialerproxy"
                            | "network_type"
                            | "network_strategy"
                            | "fallback_network_type"
                            | "plugin"
                            | "plugin_opts"
                    )
                    || lower == "path" && !transport
                {
                    return Err(CoreError::LocalConfiguration);
                }
                guard_import(value, transport || lower == "transport")?;
            }
        }
        Value::Array(items) => {
            for item in items {
                guard_import(item, transport)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn xray_outbound(outbound: &Value) -> Result<Value, CoreError> {
    let host = &outbound["server"];
    let port = &outbound["server_port"];
    let protocol = outbound["type"].as_str().ok_or(CoreError::Protocol)?;
    let transport = &outbound["transport"];
    // Xray 26.12.22 requires flat outbound settings. XHTTP cannot use Vision flow.
    let settings = match protocol {
        "vless" => json!({
            "address": host, "port": port, "id": outbound["uuid"],
            "encryption": outbound["encryption"].as_str().unwrap_or("none")
        }),
        "vmess" => json!({
            "address": host, "port": port, "id": outbound["uuid"],
            "security": outbound["security"].as_str().unwrap_or("auto")
        }),
        "trojan" => json!({
            "address": host, "port": port, "password": outbound["password"]
        }),
        _ => return Err(CoreError::Transport),
    };
    let mode = transport["mode"].as_str().unwrap_or("auto");
    if !matches!(mode, "auto" | "packet-up" | "stream-up" | "stream-one") {
        return Err(CoreError::Transport);
    }
    let tls = &outbound["tls"];
    let server_name = tls["server_name"]
        .as_str()
        .or(host.as_str())
        .ok_or(CoreError::Endpoint)?;
    let transport_host = transport["host"]
        .as_str()
        .filter(|host| !host.is_empty())
        .unwrap_or(server_name);
    let mut stream = json!({
        "network": "xhttp",
        "security": "none",
        "xhttpSettings": {
            "host": transport_host, "path": transport["path"].as_str().unwrap_or("/"), "mode": mode
        }
    });
    if !transport["extra"].is_null() {
        if !transport["extra"].is_object() {
            return Err(CoreError::Transport);
        }
        stream["xhttpSettings"]["extra"] = transport["extra"].clone();
    }
    if tls["reality"]["enabled"] == true {
        stream["security"] = json!("reality");
        stream["realitySettings"] = json!({
            "serverName": server_name,
            "fingerprint": tls["utls"]["fingerprint"].as_str().unwrap_or("chrome"),
            "password": tls["reality"]["public_key"],
            "shortId": tls["reality"]["short_id"].as_str().unwrap_or(""),
            "spiderX": tls["reality"]["spider_x"].as_str().unwrap_or("/")
        });
    } else if tls["enabled"] == true {
        stream["security"] = json!("tls");
        let tls_settings = Map::from_iter([
            ("serverName".into(), json!(server_name)),
            ("allowInsecure".into(), json!(tls["insecure"] == true)),
        ]);
        stream["tlsSettings"] = Value::Object(tls_settings);
        if let Some(fingerprint) = tls["utls"]["fingerprint"].as_str() {
            stream["tlsSettings"]["fingerprint"] = json!(fingerprint);
        }
        if tls["alpn"].is_array() {
            stream["tlsSettings"]["alpn"] = tls["alpn"].clone();
        }
    }
    Ok(json!({"protocol": protocol, "settings": settings, "streamSettings": stream}))
}
