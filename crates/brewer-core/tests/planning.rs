use std::{collections::BTreeMap, path::PathBuf};

use brewer_core::{
    ClashApiConfig, ConnectionMode, CoreError, DEFAULT_SELECTOR, PlanOptions, PortAllocator,
    RouteRule, RouteTarget, active_profile_ids, connection_plan, import_profiles,
    parse_plain_domain_list, parse_plain_ip_list, routed_connection_plan,
    routed_connection_plan_with_ports,
};

const SHADOWSOCKS: &str = "ss://YWVzLTEyOC1nY206cGFzc3dvcmQ@198.51.100.1:8888#first";
const VLESS: &str = "vless://97d503bd-ff74-4c54-b567-4a44b4363324@198.51.100.2:443?type=xhttp&security=tls&sni=example.org#second";

#[test]
fn imported_id_ignores_display_label_and_errors_hide_inputs() {
    let first = import_profiles(SHADOWSOCKS);
    let second = import_profiles(&SHADOWSOCKS.replace("#first", "#renamed"));
    assert_ne!(first.profiles[0].name, second.profiles[0].name);
    assert_eq!(first.profiles[0].id, second.profiles[0].id);
    assert!(
        !import_profiles("vless://sensitive-invalid-input")
            .errors
            .join("")
            .contains("sensitive")
    );
}

#[test]
fn route_groups_reference_multiple_profiles_with_matching_domains_or_processes() {
    let profiles =
        import_profiles(&format!("{SHADOWSOCKS}\nsocks5://203.0.113.6:1080#second")).profiles;
    let options = PlanOptions {
        mode: ConnectionMode::Tun,
        mixed_port: 2088,
        xray_enabled: false,
        bypass_lan: true,
        direct_ipv6: true,
        default_route: RouteTarget::Profile {
            id: profiles[0].id.clone(),
        },
        rules: vec![RouteRule {
            name: "Applications".into(),
            target: RouteTarget::Profile {
                id: profiles[1].id.clone(),
            },
            domains: vec!["*.пример.рф".into()],
            processes: vec![r"C:\Apps\browser.exe".into()],
            domain_lists: Default::default(),
            ip_lists: Default::default(),
            enabled: true,
        }],
        clash_api: None,
        hot_switch_profiles: Vec::new(),
    };
    assert_eq!(
        active_profile_ids(&options),
        [&profiles[0].id, &profiles[1].id]
    );
    let plan = routed_connection_plan(&profiles, &options).expect("two route profiles");
    let route = &plan.sing_box["route"];
    assert_eq!(route["final"], "proxy-1-1");
    assert_eq!(route["rules"][2]["outbound"], "direct");
    assert_eq!(route["rules"][3]["mode"], "or");
    assert_eq!(
        route["rules"][3]["rules"][0]["domain_suffix"][0],
        "xn--e1afmkfd.xn--p1ai"
    );
    assert_eq!(route["rules"][3]["outbound"], "proxy-2-1");
    assert_eq!(plan.sing_box["inbounds"][1]["type"], "tun");
    check_sing_box(&plan.sing_box);
}

fn check_sing_box(config: &serde_json::Value) {
    // Parse the synthetic plan without starting a tunnel or changing Windows routes.
    if let Some(engine) = std::env::var_os("BREWER_CHECK_SING_BOX") {
        use std::{
            io::Write,
            process::{Command, Stdio},
        };
        let mut check = Command::new(engine)
            .args(["check", "-c", "stdin"])
            .stdin(Stdio::piped())
            .spawn()
            .expect("start sing-box check");
        check
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(config).unwrap())
            .unwrap();
        assert!(
            check.wait().unwrap().success(),
            "sing-box rejected generated plan"
        );
    }
}

#[test]
fn split_dns_follows_each_profile_and_limits_ech_suppression_to_tun_domains() {
    let profiles = import_profiles(
        "http://198.51.100.1:8080#fallback\nhttp://198.51.100.2:8080#social\nhttp://198.51.100.3:8080#other",
    )
    .profiles;
    let mut options = PlanOptions {
        mode: ConnectionMode::Tun,
        mixed_port: 2088,
        xray_enabled: false,
        bypass_lan: false,
        direct_ipv6: true,
        default_route: RouteTarget::Profile {
            id: profiles[0].id.clone(),
        },
        rules: vec![
            RouteRule {
                name: "Social".into(),
                target: RouteTarget::Profile {
                    id: profiles[1].id.clone(),
                },
                domains: vec!["social.test".into()],
                processes: Vec::new(),
                domain_lists: Default::default(),
                ip_lists: Default::default(),
                enabled: true,
            },
            RouteRule {
                name: "Other".into(),
                target: RouteTarget::Profile {
                    id: profiles[2].id.clone(),
                },
                domains: vec!["other.test".into()],
                processes: Vec::new(),
                domain_lists: Default::default(),
                ip_lists: Default::default(),
                enabled: true,
            },
            RouteRule {
                name: "Blocked".into(),
                target: RouteTarget::Block,
                domains: vec!["blocked.test".into()],
                processes: Vec::new(),
                domain_lists: Default::default(),
                ip_lists: Default::default(),
                enabled: true,
            },
        ],
        clash_api: None,
        hot_switch_profiles: Vec::new(),
    };
    let plan = routed_connection_plan(&profiles, &options).expect("split TUN routing");
    let rules = &plan.sing_box["route"]["rules"];
    assert_eq!(rules[0]["action"], "sniff");
    assert_eq!(rules[0]["rules"][0]["ip_version"], 4);
    assert_eq!(rules[0]["rules"][1]["ip_version"], 6);
    assert_eq!(rules[2]["domain_suffix"][1], "social.test.");
    assert_eq!(rules[2]["outbound"], "proxy-2-1");
    assert_eq!(rules[3]["outbound"], "proxy-3-1");
    assert_eq!(plan.sing_box["route"]["final"], "proxy-1-1");

    let dns = &plan.sing_box["dns"];
    let rules = dns["rules"].as_array().expect("DNS rules");
    assert_eq!(rules.len(), 5);
    for (index, domain, outbound) in [
        (0, "social.test", "proxy-2-1"),
        (2, "other.test", "proxy-3-1"),
    ] {
        let ech = &rules[index];
        assert_eq!(ech["inbound"][0], "tun-in");
        assert_eq!(ech["domain_suffix"][0], domain);
        assert_eq!(ech["query_type"][0], "HTTPS");
        assert_eq!(ech["query_type"][1], "SVCB");
        assert_eq!(ech["action"], "predefined");
        assert_eq!(ech["rcode"], "NOERROR");
        assert_eq!(rules[index + 1]["server"], format!("dns-{outbound}"));
    }
    assert_eq!(rules[4]["action"], "reject");
    assert_eq!(dns["final"], "dns-proxy-1-1");
    let servers = dns["servers"].as_array().expect("DNS servers");
    for outbound in ["proxy-1-1", "proxy-2-1", "proxy-3-1"] {
        assert!(servers.iter().any(|server| {
            server["tag"] == format!("dns-{outbound}") && server["detour"] == outbound
        }));
    }

    options.mode = ConnectionMode::Proxy;
    let plan = routed_connection_plan(&profiles, &options).expect("split proxy routing");
    let rules = plan.sing_box["dns"]["rules"].as_array().expect("DNS rules");
    assert_eq!(rules.len(), 3);
    assert!(rules.iter().all(|rule| rule["action"] != "predefined"));
}

#[test]
fn xray_is_optional_and_a_chain_has_an_authenticated_reverse_bridge() {
    let profiles = import_profiles(&format!("{SHADOWSOCKS}\n{VLESS}")).profiles;
    assert!(profiles[1].requires_xray());
    assert!(matches!(
        connection_plan(&profiles[1..], ConnectionMode::Proxy, 2088, false),
        Err(CoreError::XrayDisabled)
    ));
    let probe = connection_plan(&profiles[1..], ConnectionMode::Proxy, 2088, true)
        .expect("isolated Xray profile");
    assert_eq!(probe.sing_box["route"]["auto_detect_interface"], true);
    assert_eq!(probe.sing_box["inbounds"][1]["tag"], "reverse-proxy-1-1");
    assert_eq!(probe.sing_box["route"]["rules"][0]["outbound"], "direct");
    assert_eq!(
        probe.xray.unwrap()["outbounds"][1]["streamSettings"]["sockopt"]["dialerProxy"],
        "reverse-proxy-1-1"
    );
    let options = PlanOptions {
        mode: ConnectionMode::Tun,
        mixed_port: 2088,
        xray_enabled: true,
        bypass_lan: false,
        direct_ipv6: true,
        default_route: RouteTarget::Chain {
            profiles: profiles.iter().map(|profile| profile.id.clone()).collect(),
        },
        rules: Vec::new(),
        clash_api: None,
        hot_switch_profiles: Vec::new(),
    };
    let plan = routed_connection_plan(&profiles, &options).expect("Xray chain");
    let xray = plan.xray.expect("Xray configuration");
    let reverse = &plan.sing_box["inbounds"][2];
    assert_eq!(reverse["listen"], "127.0.0.1");
    assert_eq!(
        reverse["users"][0]["password"],
        xray["outbounds"][0]["settings"]["pass"]
    );
    let socks = &xray["outbounds"][0]["settings"];
    assert_eq!(socks["address"], reverse["listen"]);
    assert_eq!(socks["port"], reverse["listen_port"]);
    assert_eq!(socks["user"], reverse["users"][0]["username"]);
    assert!(socks["pass"].as_str().is_some_and(|pass| !pass.is_empty()));
    assert!(socks.get("servers").is_none());
    check_sing_box(&plan.sing_box);
    check_xray(&xray);
    assert_ne!(reverse["listen_port"], xray["inbounds"][0]["port"]);
    assert_eq!(plan.sing_box["route"]["rules"][0]["outbound"], "proxy-1-1");
    assert_eq!(plan.sing_box["route"]["final"], "proxy-1-2");
}

#[test]
fn subscription_accepts_base64_and_refuses_imported_local_file_references() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let encoded = STANDARD.encode(format!("{SHADOWSOCKS}\n{VLESS}\n"));
    let result = import_profiles(&encoded);
    assert!(result.errors.is_empty());
    assert_eq!(result.profiles.len(), 2);
    let result = import_profiles(
        r#"[{"type":"http","server":"example.org","server_port":443,"tls":{"certificate_path":"secret"}}]"#,
    );
    assert!(result.profiles.is_empty());
    assert!(!result.errors.join("").contains("secret"));
}

#[test]
fn bypass_lists_pair_ip_rules_in_route_only_and_suppress_direct_aaaa_without_host_ipv6() {
    let profiles =
        import_profiles("http://198.51.100.1:8080#vpn\nhttp://198.51.100.2:8080#media").profiles;
    let options = PlanOptions {
        mode: ConnectionMode::Tun,
        mixed_port: 2088,
        xray_enabled: false,
        bypass_lan: false,
        direct_ipv6: false,
        default_route: RouteTarget::Profile {
            id: profiles[0].id.clone(),
        },
        rules: vec![
            RouteRule {
                name: "Bypass Russia".into(),
                target: RouteTarget::Direct,
                domains: Vec::new(),
                processes: Vec::new(),
                domain_lists: BTreeMap::from([("list-ru".into(), PathBuf::from("ru.srs"))]),
                ip_lists: BTreeMap::from([("list-ru-ip".into(), PathBuf::from("ru-ip.json"))]),
                enabled: true,
            },
            RouteRule {
                name: "Media".into(),
                target: RouteTarget::Profile {
                    id: profiles[1].id.clone(),
                },
                domains: vec!["media.test".into()],
                processes: Vec::new(),
                domain_lists: Default::default(),
                ip_lists: Default::default(),
                enabled: true,
            },
        ],
        clash_api: None,
        hot_switch_profiles: Vec::new(),
    };
    let plan = routed_connection_plan(&profiles, &options).expect("bypass plan");
    let route_rules = plan.sing_box["route"]["rules"]
        .as_array()
        .expect("route rules");
    assert_eq!(
        route_rules[2]["rule_set"],
        serde_json::json!(["list-ru", "list-ru-ip"])
    );
    assert_eq!(route_rules[2]["outbound"], "direct");
    let rule_sets = plan.sing_box["route"]["rule_set"]
        .as_array()
        .expect("rule sets");
    assert_eq!(rule_sets.len(), 2);
    assert_eq!(rule_sets[0]["format"], "binary");
    assert_eq!(rule_sets[1]["format"], "source");

    let dns_rules = plan.sing_box["dns"]["rules"].as_array().expect("dns rules");
    assert_eq!(dns_rules[0]["rule_set"], serde_json::json!(["list-ru"]));
    assert_eq!(
        dns_rules[0]["query_type"],
        serde_json::json!(["HTTPS", "SVCB", "AAAA"])
    );
    assert_eq!(dns_rules[1]["rule_set"], serde_json::json!(["list-ru"]));
    assert_eq!(dns_rules[1]["server"], "dns-local");
    // Proxy-routed groups keep AAAA enabled for VPN IPv6 connectivity.
    assert_eq!(
        dns_rules[2]["query_type"],
        serde_json::json!(["HTTPS", "SVCB"])
    );
}

#[test]
fn clash_api_selector_hot_switch_and_pure_port_allocator() {
    struct SeqPorts(u16);
    impl PortAllocator for SeqPorts {
        fn next_port(&mut self) -> Result<u16, CoreError> {
            let p = self.0;
            self.0 += 1;
            Ok(p)
        }
    }

    let profiles = import_profiles(&format!(
        "{SHADOWSOCKS}\nhttp://198.51.100.3:8080#germany\n{VLESS}"
    ))
    .profiles;
    let options = PlanOptions {
        mode: ConnectionMode::Proxy,
        mixed_port: 2088,
        xray_enabled: true,
        bypass_lan: true,
        direct_ipv6: true,
        default_route: RouteTarget::Profile {
            id: profiles[0].id.clone(),
        },
        rules: Vec::new(),
        clash_api: Some(ClashApiConfig {
            port: 19090,
            secret: "tok-123".into(),
        }),
        hot_switch_profiles: profiles.iter().map(|p| p.id.clone()).collect(),
    };
    let mut ports = SeqPorts(40_000);
    let plan =
        routed_connection_plan_with_ports(&profiles, &options, &mut ports).expect("selector plan");
    assert_eq!(plan.sing_box["route"]["final"], DEFAULT_SELECTOR);
    assert_eq!(
        plan.sing_box["experimental"]["clash_api"]["external_controller"],
        "127.0.0.1:19090"
    );
    assert!(plan.ready_ports.contains(&19090));
    assert!(plan.selector_map.contains_key(&profiles[0].id));
    assert!(plan.selector_map.contains_key(&profiles[1].id));
    assert!(plan.selector_map.contains_key("direct"));
    // Non-active Xray profile should NOT spawn an unnecessary bridge.
    assert!(!plan.selector_map.contains_key(&profiles[2].id));
    assert!(plan.xray.is_none());
}

#[test]
fn plain_domain_and_ip_list_parsers_support_antizapret_formats() {
    let dom = parse_plain_domain_list(
        "# comment\n||youtube.com^\n*.discord.gg\n0.0.0.0 tracker.example.org\n",
    )
    .expect("domains");
    let suffixes = dom["rules"][0]["domain_suffix"].as_array().unwrap();
    assert_eq!(suffixes.len(), 3);

    let ips = parse_plain_ip_list("# telegram\n149.154.160.0/20\n91.108.56.130\n").expect("ips");
    let cidrs = ips["rules"][0]["ip_cidr"].as_array().unwrap();
    assert!(cidrs.iter().any(|v| v == "149.154.160.0/20"));
    assert!(cidrs.iter().any(|v| v == "91.108.56.130/32"));
}

#[test]
fn xray_xhttp_strips_flow_sets_asis_routing_and_registers_reverse_ready_ports() {
    struct SeqPorts(u16);
    impl PortAllocator for SeqPorts {
        fn next_port(&mut self) -> Result<u16, CoreError> {
            let p = self.0;
            self.0 += 1;
            Ok(p)
        }
    }

    let vless_with_flow = "vless://97d503bd-ff74-4c54-b567-4a44b4363324@198.51.100.2:443?type=xhttp&security=tls&sni=example.org&flow=xtls-rprx-vision#xhttp";
    let profiles = import_profiles(vless_with_flow).profiles;
    assert_eq!(profiles.len(), 1);
    assert!(profiles[0].requires_xray());

    let options = PlanOptions {
        mode: ConnectionMode::Tun,
        mixed_port: 2088,
        xray_enabled: true,
        bypass_lan: true,
        direct_ipv6: true,
        default_route: RouteTarget::Profile {
            id: profiles[0].id.clone(),
        },
        rules: Vec::new(),
        clash_api: Some(ClashApiConfig {
            port: 19091,
            secret: "sec".into(),
        }),
        hot_switch_profiles: vec![profiles[0].id.clone()],
    };
    let mut ports = SeqPorts(41_000);
    let plan =
        routed_connection_plan_with_ports(&profiles, &options, &mut ports).expect("xray tun plan");

    let xray = plan.xray.expect("xray config");
    assert_eq!(xray["routing"]["domainStrategy"], "AsIs");
    assert_eq!(xray["inbounds"][0]["sniffing"]["enabled"], false);
    // `flow` must be omitted on XHTTP so Xray accepts the outbound.
    check_sing_box(&plan.sing_box);
    check_xray(&xray);
    let vless_user = &xray["outbounds"][1]["settings"];
    assert_eq!(vless_user["encryption"], "none");
    assert!(vless_user.get("vnext").is_none());
    assert!(vless_user.get("flow").is_none());

    // Reverse port must be included in ready_ports and its inbound routed to local DNS.
    let reverse_port = plan.sing_box["inbounds"][2]["listen_port"]
        .as_u64()
        .expect("reverse port") as u16;
    assert!(plan.ready_ports.contains(&reverse_port));
    assert_eq!(
        plan.sing_box["dns"]["rules"][0]["inbound"][0],
        "reverse-proxy-1-1"
    );
    assert_eq!(plan.sing_box["dns"]["rules"][0]["server"], "dns-local");
    // Xray default profile must NOT be wrapped into `default-select`.
    assert!(plan.selector_map.is_empty());
}

fn check_xray(config: &serde_json::Value) {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    if let Some(engine) = std::env::var_os("BREWER_CHECK_XRAY") {
        let mut check = Command::new(engine)
            .args(["run", "-test", "-format", "json", "-c", "stdin:"])
            .stdin(Stdio::piped())
            .spawn()
            .expect("start Xray config check");
        check
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(config).unwrap())
            .unwrap();
        assert!(
            check.wait().unwrap().success(),
            "Xray rejected the generated plan"
        );
    }
}

#[test]
fn xray_flat_settings_for_new_and_saved_xhttp_profiles() {
    use serde_json::json;
    let id = "97d503bd-ff74-4c54-b567-4a44b4363324";
    for protocol in ["vless", "vmess", "trojan"] {
        let url = format!(
            "{protocol}://{id}@198.51.100.2:443?type=xhttp&security=tls&sni=example.org#test"
        );
        let profiles = import_profiles(&url).profiles;
        assert_eq!(profiles.len(), 1, "{protocol}");
        let mut stored = serde_json::to_value(&profiles[0]).unwrap();
        let credential = if protocol == "trojan" {
            "password"
        } else {
            "id"
        };
        assert_eq!(stored["xray"]["settings"][credential], id);
        stored["xray"]["settings"] = if protocol == "trojan" {
            json!({"servers":[{"address":"198.51.100.2","port":443,"password":id}]})
        } else {
            json!({"vnext":[{"address":"198.51.100.2","port":443,"users":[{"id":id}]}]})
        };
        let legacy: brewer_core::Profile = serde_json::from_value(stored).unwrap();
        assert_eq!(legacy.id, profiles[0].id);
        for profile in [&profiles[0], &legacy] {
            let plan = connection_plan(
                std::slice::from_ref(profile),
                ConnectionMode::Proxy,
                2088,
                true,
            )
            .unwrap();
            let config = plan.xray.unwrap();
            let socks = &config["outbounds"][0];
            assert_eq!(socks["tag"], "reverse-proxy-1-1");
            assert_eq!(socks["settings"]["user"], "brewer");
            assert_eq!(
                socks["settings"]["pass"],
                plan.sing_box["inbounds"][1]["users"][0]["password"]
            );
            let settings = &config["outbounds"][1]["settings"];
            assert_eq!(settings["address"], "198.51.100.2");
            assert_eq!(settings["port"], 443);
            assert_eq!(settings[credential], id);
            assert!(settings.get("vnext").is_none() && settings.get("servers").is_none());
            check_sing_box(&plan.sing_box);
            check_xray(&config);
        }
    }
}
