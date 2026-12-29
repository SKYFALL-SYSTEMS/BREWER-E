use tokio::sync::watch;

/// Watches OS IP interface / sleep-resume transitions and bumps a watch counter
/// whenever the underlying network topology changes.
pub struct NetworkWatcher {
    #[cfg(windows)]
    _handle: Option<windows::Registration>,
    rx: watch::Receiver<u64>,
}

impl NetworkWatcher {
    pub fn start() -> Self {
        let (tx, rx) = watch::channel(0u64);
        #[cfg(windows)]
        let handle = windows::register(tx).ok();
        #[cfg(not(windows))]
        let _ = tx;
        Self {
            #[cfg(windows)]
            _handle: handle,
            rx,
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.rx.clone()
    }
}

#[cfg(windows)]
mod windows {
    use std::{
        ffi::c_void,
        ptr,
        sync::atomic::{AtomicU64, Ordering},
    };

    use tokio::sync::watch;
    use windows_sys::Win32::{
        Foundation::HANDLE,
        NetworkManagement::IpHelper::{
            CancelMibChangeNotify2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
            NotifyIpInterfaceChange,
        },
        Networking::WinSock::AF_UNSPEC,
    };

    struct CallbackContext {
        tx: watch::Sender<u64>,
        seq: AtomicU64,
    }

    pub(super) struct Registration {
        handle: HANDLE,
        ctx: *mut CallbackContext,
    }

    unsafe impl Send for Registration {}
    unsafe impl Sync for Registration {}

    impl Drop for Registration {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe { CancelMibChangeNotify2(self.handle) };
            }
            if !self.ctx.is_null() {
                unsafe { drop(Box::from_raw(self.ctx)) };
            }
        }
    }

    unsafe extern "system" fn on_interface_change(
        caller_context: *const c_void,
        _row: *const MIB_IPINTERFACE_ROW,
        _notification_type: MIB_NOTIFICATION_TYPE,
    ) {
        if caller_context.is_null() {
            return;
        }
        let ctx = unsafe { &*(caller_context as *const CallbackContext) };
        let next = ctx.seq.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = ctx.tx.send(next);
    }

    pub(super) fn register(tx: watch::Sender<u64>) -> Result<Registration, u32> {
        let ctx = Box::into_raw(Box::new(CallbackContext {
            tx,
            seq: AtomicU64::new(0),
        }));
        let mut handle: HANDLE = ptr::null_mut();
        let status = unsafe {
            NotifyIpInterfaceChange(
                AF_UNSPEC,
                Some(on_interface_change),
                ctx.cast(),
                false,
                &mut handle,
            )
        };
        if status != 0 {
            unsafe { drop(Box::from_raw(ctx)) };
            return Err(status);
        }
        Ok(Registration { handle, ctx })
    }
}
