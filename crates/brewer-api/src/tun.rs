use anyhow::Result;

pub(crate) fn ensure_available() -> Result<()> {
    #[cfg(windows)]
    if let Some(adapter) = windows::active_tunnel()? {
        anyhow::bail!(
            "TUN уже использует сетевой адаптер «{adapter}». Отключите этот VPN или выберите режим «Локальный прокси»."
        );
    }
    Ok(())
}

pub(crate) fn has_physical_ipv6() -> bool {
    #[cfg(windows)]
    {
        windows::has_physical_ipv6().unwrap_or(true)
    }
    #[cfg(not(windows))]
    {
        true
    }
}

#[cfg(windows)]
mod windows {
    use anyhow::{Context, Result};
    use std::{collections::HashSet, io, ptr, slice};
    use windows_sys::Win32::{
        NetworkManagement::{
            IpHelper::{
                FreeMibTable, GetIfEntry2, GetIpForwardTable2, IF_TYPE_PROP_VIRTUAL,
                IF_TYPE_TUNNEL, MIB_IF_ROW2, MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2,
            },
            Ndis::{IfOperStatusUp, TUNNEL_TYPE_NONE},
        },
        Networking::WinSock::{AF_INET6, AF_UNSPEC},
    };

    struct RouteTable(*mut MIB_IPFORWARD_TABLE2);

    impl Drop for RouteTable {
        fn drop(&mut self) {
            unsafe { FreeMibTable(self.0.cast()) };
        }
    }

    fn route_table(family: u16) -> Result<Option<RouteTable>> {
        let mut table = ptr::null_mut();
        let result = unsafe { GetIpForwardTable2(family, &mut table) };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32))
                .context("Не удалось проверить активные маршруты Windows");
        }
        if table.is_null() {
            return Ok(None);
        }
        Ok(Some(RouteTable(table)))
    }

    fn rows(table: &RouteTable) -> &[MIB_IPFORWARD_ROW2] {
        // The API returns a flexible array of NumEntries rows and owns the allocation.
        unsafe {
            slice::from_raw_parts(
                ptr::addr_of!((*table.0).Table).cast(),
                (*table.0).NumEntries as usize,
            )
        }
    }

    fn is_tunnel_adapter(adapter: &MIB_IF_ROW2) -> bool {
        let description = wide_string(&adapter.Description).to_ascii_lowercase();
        adapter.Type == IF_TYPE_TUNNEL
            || adapter.Type == IF_TYPE_PROP_VIRTUAL
            || adapter.TunnelType != TUNNEL_TYPE_NONE
            || ["wintun", "wireguard", "tap-windows", "sing-tun"]
                .iter()
                .any(|name| description.contains(name))
    }

    pub(super) fn active_tunnel() -> Result<Option<String>> {
        let Some(table) = route_table(AF_UNSPEC)? else {
            return Ok(None);
        };
        let mut examined = HashSet::new();
        for route in rows(&table) {
            // VPNs can replace the default route with several broad prefixes.
            if route.Loopback
                || route.ValidLifetime == 0
                || route.DestinationPrefix.PrefixLength > 2
                || !examined.insert(route.InterfaceIndex)
            {
                continue;
            }
            let mut adapter = MIB_IF_ROW2 {
                InterfaceIndex: route.InterfaceIndex,
                ..MIB_IF_ROW2::default()
            };
            if unsafe { GetIfEntry2(&mut adapter) } != 0 || adapter.OperStatus != IfOperStatusUp {
                continue;
            }
            if is_tunnel_adapter(&adapter) {
                let alias = wide_string(&adapter.Alias);
                return Ok(Some(if alias.is_empty() {
                    format!("№ {}", route.InterfaceIndex)
                } else {
                    alias
                }));
            }
        }
        Ok(None)
    }

    pub(super) fn has_physical_ipv6() -> Result<bool> {
        let Some(table) = route_table(AF_INET6)? else {
            return Ok(false);
        };
        let mut examined = HashSet::new();
        for route in rows(&table) {
            if route.Loopback
                || route.ValidLifetime == 0
                || route.DestinationPrefix.PrefixLength > 2
                || !examined.insert(route.InterfaceIndex)
            {
                continue;
            }
            let mut adapter = MIB_IF_ROW2 {
                InterfaceIndex: route.InterfaceIndex,
                ..MIB_IF_ROW2::default()
            };
            if unsafe { GetIfEntry2(&mut adapter) } != 0 || adapter.OperStatus != IfOperStatusUp {
                continue;
            }
            if !is_tunnel_adapter(&adapter) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn wide_string(data: &[u16]) -> String {
        String::from_utf16_lossy(data.split(|&unit| unit == 0).next().unwrap_or_default())
    }
}
