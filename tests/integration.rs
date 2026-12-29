#![cfg(all(windows, target_arch = "x86_64"))]

use std::{fs, net::Ipv4Addr, time::Duration};

use anyhow::{Context, Result, ensure};
use brewer_api::{BrewerApi, Location, Phase, Rule, Settings};
use brewer_core::ConnectionMode;
use brewer_storage::RuleAction;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufStream},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

#[tokio::test]
async fn reopens_dpapi_state_with_profiles_rules_and_map_location() -> Result<()> {
    const PASSWORD: &str = "test-only-brewer-password";
    let directory = tempfile::tempdir()?;
    let api = BrewerApi::new(directory.path().to_owned())?;
    let imported = api
        .import_profiles(&format!(
            "socks5://tester:{PASSWORD}@edge.example.test:1080#Test profile"
        ))
        .await?;
    assert_eq!(imported.added, 1);
    assert!(imported.errors.is_empty());

    let original = api.snapshot()?;
    let profile_id = original.profiles[0].id.clone();
    assert!(!serde_json::to_string(&original)?.contains(PASSWORD));
    api.update_settings(Settings {
        selected_profile_id: Some(profile_id.clone()),
        xray_enabled: false,
        ..original.settings
    })
    .await?;
    api.save_rules(vec![profile_rule("routed.test", &profile_id)])
        .await?;
    api.set_profile_location(
        &profile_id,
        Some(Location {
            latitude: 59.3293,
            longitude: 18.0686,
            label: "Stockholm".into(),
        }),
    )?;
    drop(api);

    let encrypted = fs::read(directory.path().join("state.v1"))?;
    assert!(serde_json::from_slice::<serde_json::Value>(&encrypted).is_err());
    assert!(
        !encrypted
            .windows(PASSWORD.len())
            .any(|part| part == PASSWORD.as_bytes())
    );

    let reopened = BrewerApi::new(directory.path().to_owned())?.snapshot()?;
    assert_eq!(reopened.profiles.len(), 1);
    assert_eq!(reopened.profiles[0].name, "Test profile");
    assert_eq!(reopened.profiles[0].id, profile_id);
    assert_eq!(
        reopened.profiles[0].location.as_ref().unwrap().label,
        "Stockholm"
    );
    assert_eq!(
        reopened.settings.selected_profile_id.as_deref(),
        Some(profile_id.as_str())
    );
    assert!(!reopened.settings.xray_enabled);
    assert_eq!(reopened.rules.len(), 1);
    assert_eq!(
        reopened.rules[0].profile_id.as_deref(),
        Some(profile_id.as_str())
    );
    assert_eq!(reopened.rules[0].domains, ["routed.test"]);
    assert_eq!(reopened.status.phase, Phase::Disconnected);

    // Portable encrypted backup roundtrip (Argon2id + ChaCha20-Poly1305)
    let backup = BrewerApi::new(directory.path().to_owned())?
        .export_backup("brewer-010-passphrase")?;
    let restored_dir = tempfile::tempdir()?;
    let restored_api = BrewerApi::new(restored_dir.path().to_owned())?;
    restored_api
        .import_backup(&backup, "brewer-010-passphrase")
        .await?;
    let restored = restored_api.snapshot()?;
    assert_eq!(restored.profiles.len(), 1);
    assert_eq!(restored.profiles[0].id, profile_id);
    assert_eq!(restored.rules.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "downloads the pinned Windows sing-box release and starts local HTTP proxies"]
async fn routes_three_profiles_with_an_occupied_preferred_proxy_port() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let fallback = HttpProxy::start("fallback").await?;
    let social = HttpProxy::start("social").await?;
    let other = HttpProxy::start("other").await?;
    let port_reservation = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let preferred_port = port_reservation.local_addr()?.port();
    let api = BrewerApi::new(directory.path().to_owned())?;
    assert!(!api.status().sing_box_installed);

    let imported = api
        .import_profiles(&format!(
            "http://127.0.0.1:{}#Fallback\nhttp://127.0.0.1:{}#Social\nhttp://127.0.0.1:{}#Other",
            fallback.port, social.port, other.port
        ))
        .await?;
    assert_eq!(imported.added, 3);
    assert!(imported.errors.is_empty());

    let snapshot = api.snapshot()?;
    let fallback_id = snapshot.profiles[0].id.clone();
    let social_id = snapshot.profiles[1].id.clone();
    let other_id = snapshot.profiles[2].id.clone();
    api.update_settings(Settings {
        mode: ConnectionMode::Proxy,
        port: preferred_port,
        xray_enabled: false,
        selected_profile_id: Some(fallback_id.clone()),
        bypass_lan: false,
        ..snapshot.settings
    })
    .await?;
    let mut social_rule = profile_rule("social.test", &social_id);
    social_rule.domains.push("special.other.test".into());
    assert!(
        api.snapshot()?
            .domain_lists
            .iter()
            .all(|list| !list.installed)
    );
    api.download_domain_list("telegram").await?;
    api.download_domain_list("youtube").await?;
    assert!(directory.path().join("domain-lists/telegram.json").is_file());
    assert!(directory.path().join("domain-lists/telegram-ip.json").is_file());
    assert!(directory.path().join("domain-lists/youtube.json").is_file());
    social_rule.domain_lists.push("telegram".into());
    social_rule.domain_lists.push("youtube".into());
    api.save_rules(vec![social_rule, profile_rule("other.test", &other_id)])
        .await?;

    let connected = api.connect().await?;
    drop(port_reservation);
    let result = async {
        ensure!(
            connected.phase == Phase::Connected,
            "session did not connect"
        );
        ensure!(
            connected.active_profile_ids == [fallback_id, social_id, other_id],
            "both group profiles and the fallback must be active"
        );
        ensure!(
            connected.sing_box_installed,
            "the sing-box engine did not install"
        );
        ensure!(
            !connected.xray_installed && !connected.xray_running,
            "Xray must remain optional"
        );
        let active_port = connected
            .proxy_port
            .context("actual proxy port was not published")?;
        ensure!(
            active_port != preferred_port,
            "busy preferred port was reused"
        );
        ensure!(
            api.snapshot()?.settings.port == preferred_port,
            "saved preference was changed"
        );
        let client = reqwest::Client::builder()
            .no_proxy()
            .proxy(reqwest::Proxy::all(format!(
                "http://127.0.0.1:{active_port}"
            ))?)
            .timeout(Duration::from_secs(8))
            .build()?;
        for (url, expected) in [
            ("http://default.test/", "fallback"),
            ("http://social.test/", "social"),
            ("http://nested.social.test./", "social"),
            ("http://other.test/", "other"),
            ("http://special.other.test/", "social"),
            ("http://telegram.org/", "social"),
            ("http://notsocial.test/", "fallback"),
        ] {
            let response = client
                .get(url)
                .send()
                .await?
                .error_for_status()?
                .text()
                .await?;
            ensure!(
                response == expected,
                "incorrect route for {url}: {response}"
            );
        }
        Ok(())
    }
    .await;
    let disconnected = api.disconnect().await?;
    result?;
    assert_eq!(disconnected.phase, Phase::Disconnected);
    assert!(disconnected.active_profile_ids.is_empty());
    assert_eq!(disconnected.proxy_port, None);
    Ok(())
}

#[tokio::test]
#[ignore = "downloads the catalog from external providers"]
async fn downloads_all_catalog_domain_and_ip_lists() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let api = BrewerApi::new(directory.path().to_owned())?;
    let lists = api.snapshot()?.domain_lists;
    assert!(!lists.is_empty());
    let mut failures = Vec::new();
    for list in lists {
        let id = list.id;
        if let Err(error) = api.download_domain_list(&id).await {
            failures.push(format!("{id}: {error:#}"));
            continue;
        }
        for (suffix, expected) in [("", list.kind.contains("domains")), ("-ip", list.kind.contains("ips"))] {
            let path = directory.path().join(format!("domain-lists/{id}{suffix}.json"));
            assert_eq!(path.is_file(), expected, "Unexpected file state for {id}{suffix}");
        }
    }
    ensure!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(api.snapshot()?.domain_lists.iter().all(|list| list.installed));
    Ok(())
}

fn profile_rule(domain: &str, profile_id: &str) -> Rule {
    Rule {
        id: domain.into(),
        name: domain.into(),
        enabled: true,
        domains: vec![domain.into()],
        processes: Vec::new(),
        domain_lists: Vec::new(),
        profile_id: Some(profile_id.to_owned()),
        action: RuleAction::Profile,
        chain_profile_ids: Vec::new(),
    }
}

struct HttpProxy {
    port: u16,
    task: JoinHandle<()>,
}

impl HttpProxy {
    async fn start(response: &'static str) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let _ = tokio::time::timeout(Duration::from_secs(5), reply(stream, response)).await;
            }
        });
        Ok(Self { port, task })
    }
}

impl Drop for HttpProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn reply(stream: TcpStream, body: &str) -> Result<()> {
    let mut stream = BufStream::new(stream);
    let request = read_headers(&mut stream).await?;
    if request.starts_with("CONNECT ") {
        stream
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
        stream.flush().await?;
        read_headers(&mut stream).await?;
    }
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

async fn read_headers(stream: &mut BufStream<TcpStream>) -> Result<String> {
    let mut request = String::new();
    ensure!(
        stream.read_line(&mut request).await? > 0,
        "empty proxy request"
    );
    let mut line = String::new();
    let mut size = request.len();
    loop {
        line.clear();
        let read = stream
            .read_line(&mut line)
            .await
            .context("could not read proxy request")?;
        ensure!(read > 0, "incomplete proxy request");
        size += read;
        ensure!(size <= 8192, "proxy request too large");
        if line == "\r\n" {
            return Ok(request);
        }
    }
}
