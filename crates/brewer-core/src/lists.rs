use std::{collections::BTreeSet, net::IpAddr};

use serde_json::{Value, json};
use url::Host;

use crate::CoreError;

/// Parses a plain-text domain list (one entry per line; supports comments, `*.domain`,
/// `||domain^` AdGuard syntax, and `0.0.0.0 domain` hosts syntax) into a sing-box
/// rule-set source JSON document.
pub fn parse_plain_domain_list(text: &str) -> Result<Value, CoreError> {
    let mut suffixes = BTreeSet::new();
    for raw in text.lines() {
        let line = raw
            .split(['#', ';'])
            .next()
            .unwrap_or_default()
            .trim();
        if line.is_empty() || line.starts_with('!') || line.starts_with("//") {
            continue;
        }
        // Support hosts-file rows like `0.0.0.0 example.com`
        let candidate = match line.split_whitespace().collect::<Vec<_>>().as_slice() {
            [first, second, ..] if first.parse::<IpAddr>().is_ok() => *second,
            [single] => *single,
            _ => continue,
        };
        let cleaned = candidate
            .trim_start_matches("||")
            .trim_end_matches('^')
            .trim_start_matches("*.")
            .trim_matches('.');
        if cleaned.is_empty()
            || cleaned
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '/' | '\\' | ':' | '@' | '*'))
        {
            continue;
        }
        if let Ok(Host::Domain(domain)) = Host::parse(cleaned)
            && !domain.is_empty()
            && domain != "localhost"
        {
            suffixes.insert(domain.to_ascii_lowercase());
        }
    }
    if suffixes.is_empty() {
        return Err(CoreError::Malformed);
    }
    Ok(json!({
        "version": 2,
        "rules": [{
            "domain_suffix": suffixes.into_iter().collect::<Vec<_>>()
        }]
    }))
}

/// Parses a plain-text IP/CIDR list (one IP or CIDR per line, ignoring comments) into a
/// sing-box rule-set source JSON document.
pub fn parse_plain_ip_list(text: &str) -> Result<Value, CoreError> {
    let mut cidrs = BTreeSet::new();
    for raw in text.lines() {
        let line = raw
            .split(['#', ';'])
            .next()
            .unwrap_or_default()
            .trim();
        if line.is_empty() || line.starts_with('!') || line.starts_with("//") {
            continue;
        }
        let token = line.split_whitespace().next().unwrap_or_default();
        if let Some((addr, prefix)) = token.split_once('/') {
            let Ok(ip) = addr.parse::<IpAddr>() else {
                continue;
            };
            let Ok(bits) = prefix.parse::<u8>() else {
                continue;
            };
            let valid = match ip {
                IpAddr::V4(_) => bits <= 32,
                IpAddr::V6(_) => bits <= 128,
            };
            if valid {
                cidrs.insert(format!("{ip}/{bits}"));
            }
        } else if let Ok(ip) = token.parse::<IpAddr>() {
            let suffix = match ip {
                IpAddr::V4(_) => 32,
                IpAddr::V6(_) => 128,
            };
            cidrs.insert(format!("{ip}/{suffix}"));
        }
    }
    if cidrs.is_empty() {
        return Err(CoreError::Malformed);
    }
    Ok(json!({
        "version": 2,
        "rules": [{
            "ip_cidr": cidrs.into_iter().collect::<Vec<_>>()
        }]
    }))
}
