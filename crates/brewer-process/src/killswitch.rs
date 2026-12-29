use std::path::Path;

use anyhow::Result;

/// Crash-safe Windows Filtering Platform (WFP) dynamic Kill-Switch.
/// Uses `FWPM_SESSION_FLAG_DYNAMIC` so the Windows kernel automatically tears down
/// all blocking filters if the process exits or crashes — never permanently bricking internet.
pub struct KillSwitchGuard {
    #[cfg(windows)]
    _engine: windows::WfpEngine,
}

impl KillSwitchGuard {
    /// Activates outbound IPv4/IPv6 block for all non-loopback traffic except the
    /// listed executables (BREWER-E / sing-box / xray) so reconnecting remains possible.
    pub fn engage(allowed_apps: &[&Path]) -> Result<Self> {
        #[cfg(windows)]
        {
            let engine = windows::engage(allowed_apps)?;
            Ok(Self { _engine: engine })
        }
        #[cfg(not(windows))]
        {
            let _ = allowed_apps;
            Ok(Self {})
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt, path::Path, ptr};

    use anyhow::{Context, Result};
    use windows_sys::{
        Win32::{
            Foundation::HANDLE,
            NetworkManagement::WindowsFilteringPlatform::{
                FWP_ACTION_BLOCK, FWP_ACTION_PERMIT, FWP_BYTE_BLOB, FWP_BYTE_BLOB_TYPE,
                FWP_CONDITION_FLAG_IS_LOOPBACK, FWP_MATCH_EQUAL, FWP_MATCH_FLAGS_ALL_SET,
                FWP_UINT8, FWP_UINT32, FWPM_CONDITION_ALE_APP_ID, FWPM_CONDITION_FLAGS,
                FWPM_DISPLAY_DATA0, FWPM_FILTER_CONDITION0, FWPM_FILTER0,
                FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6, FWPM_SESSION0,
                FWPM_SESSION_FLAG_DYNAMIC, FWPM_SUBLAYER0, FwpmEngineClose0, FwpmEngineOpen0,
                FwpmFilterAdd0, FwpmFreeMemory0, FwpmGetAppIdFromFileName0, FwpmSubLayerAdd0,
            },
            System::Rpc::RPC_C_AUTHN_DEFAULT,
        },
        core::GUID,
    };

    const SUBLAYER_GUID: GUID = GUID::from_u128(0x7e4d_91c2_5a31_4c88_9c12_88b7_0b2e_1010);

    pub(super) struct WfpEngine(HANDLE);

    // The WFP handle is thread-safe and closed on Drop.
    unsafe impl Send for WfpEngine {}
    unsafe impl Sync for WfpEngine {}

    impl Drop for WfpEngine {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { FwpmEngineClose0(self.0) };
            }
        }
    }

    fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
        value
            .as_ref()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn check(status: u32, context: &'static str) -> Result<()> {
        if status == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(status as i32)).context(context)
        }
    }

    pub(super) fn engage(allowed_apps: &[&Path]) -> Result<WfpEngine> {
        let mut session_name = wide("BREWER-E Kill-Switch");
        let session = FWPM_SESSION0 {
            flags: FWPM_SESSION_FLAG_DYNAMIC,
            displayData: FWPM_DISPLAY_DATA0 {
                name: session_name.as_mut_ptr(),
                description: ptr::null_mut(),
            },
            ..Default::default()
        };
        let mut handle: HANDLE = ptr::null_mut();
        check(
            unsafe {
                FwpmEngineOpen0(
                    ptr::null(),
                    RPC_C_AUTHN_DEFAULT as u32,
                    ptr::null(),
                    &session,
                    &mut handle,
                )
            },
            "Не удалось открыть Windows Filtering Platform (нужны права администратора)",
        )?;
        let engine = WfpEngine(handle);

        let mut sublayer_name = wide("BREWER-E Kill-Switch Sublayer");
        let sublayer = FWPM_SUBLAYER0 {
            subLayerKey: SUBLAYER_GUID,
            displayData: FWPM_DISPLAY_DATA0 {
                name: sublayer_name.as_mut_ptr(),
                description: ptr::null_mut(),
            },
            weight: u16::MAX,
            ..Default::default()
        };
        check(
            unsafe { FwpmSubLayerAdd0(engine.0, &sublayer, ptr::null_mut()) },
            "Не удалось создать WFP sublayer",
        )?;

        for layer in [
            FWPM_LAYER_ALE_AUTH_CONNECT_V4,
            FWPM_LAYER_ALE_AUTH_CONNECT_V6,
        ] {
            add_loopback_permit(engine.0, layer)?;
            for app in allowed_apps {
                if app.is_file() {
                    let _ = add_app_permit(engine.0, layer, app);
                }
            }
            add_default_block(engine.0, layer)?;
        }

        Ok(engine)
    }

    fn add_loopback_permit(engine: HANDLE, layer: GUID) -> Result<()> {
        let mut name = wide("BREWER-E Permit Loopback");
        let mut condition = FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_FLAGS,
            matchType: FWP_MATCH_FLAGS_ALL_SET,
            ..Default::default()
        };
        condition.conditionValue.r#type = FWP_UINT32;
        condition.conditionValue.Anonymous.uint32 = FWP_CONDITION_FLAG_IS_LOOPBACK;

        let mut filter = FWPM_FILTER0 {
            displayData: FWPM_DISPLAY_DATA0 {
                name: name.as_mut_ptr(),
                description: ptr::null_mut(),
            },
            layerKey: layer,
            subLayerKey: SUBLAYER_GUID,
            numFilterConditions: 1,
            filterCondition: &mut condition,
            ..Default::default()
        };
        filter.weight.r#type = FWP_UINT8;
        filter.weight.Anonymous.uint8 = 15;
        filter.action.r#type = FWP_ACTION_PERMIT;

        let mut id = 0u64;
        check(
            unsafe { FwpmFilterAdd0(engine, &filter, ptr::null_mut(), &mut id) },
            "Не удалось добавить правило WFP для loopback",
        )
    }

    fn add_app_permit(engine: HANDLE, layer: GUID, path: &Path) -> Result<()> {
        let path_w = wide(path.as_os_str());
        let mut blob: *mut FWP_BYTE_BLOB = ptr::null_mut();
        check(
            unsafe { FwpmGetAppIdFromFileName0(path_w.as_ptr(), &mut blob) },
            "Не удалось получить AppId для WFP",
        )?;
        struct BlobGuard(*mut FWP_BYTE_BLOB);
        impl Drop for BlobGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    let mut p = self.0.cast();
                    unsafe { FwpmFreeMemory0(&mut p) };
                }
            }
        }
        let _guard = BlobGuard(blob);

        let mut name = wide("BREWER-E Permit Engine");
        let mut condition = FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_ALE_APP_ID,
            matchType: FWP_MATCH_EQUAL,
            ..Default::default()
        };
        condition.conditionValue.r#type = FWP_BYTE_BLOB_TYPE;
        condition.conditionValue.Anonymous.byteBlob = blob;

        let mut filter = FWPM_FILTER0 {
            displayData: FWPM_DISPLAY_DATA0 {
                name: name.as_mut_ptr(),
                description: ptr::null_mut(),
            },
            layerKey: layer,
            subLayerKey: SUBLAYER_GUID,
            numFilterConditions: 1,
            filterCondition: &mut condition,
            ..Default::default()
        };
        filter.weight.r#type = FWP_UINT8;
        filter.weight.Anonymous.uint8 = 14;
        filter.action.r#type = FWP_ACTION_PERMIT;

        let mut id = 0u64;
        check(
            unsafe { FwpmFilterAdd0(engine, &filter, ptr::null_mut(), &mut id) },
            "Не удалось добавить правило WFP для ядра",
        )
    }

    fn add_default_block(engine: HANDLE, layer: GUID) -> Result<()> {
        let mut name = wide("BREWER-E Kill-Switch Block");
        let mut filter = FWPM_FILTER0 {
            displayData: FWPM_DISPLAY_DATA0 {
                name: name.as_mut_ptr(),
                description: ptr::null_mut(),
            },
            layerKey: layer,
            subLayerKey: SUBLAYER_GUID,
            ..Default::default()
        };
        filter.weight.r#type = FWP_UINT8;
        filter.weight.Anonymous.uint8 = 1;
        filter.action.r#type = FWP_ACTION_BLOCK;

        let mut id = 0u64;
        check(
            unsafe { FwpmFilterAdd0(engine, &filter, ptr::null_mut(), &mut id) },
            "Не удалось добавить блокирующее правило WFP",
        )
    }
}
