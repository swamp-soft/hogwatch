//! Small thread-affine wrapper for bounded queries on local WMI namespaces.
use std::marker::PhantomData;
use std::time::{Duration, Instant};
use windows::Win32::System::{
    Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoSetProxyBlanket, CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
        RPC_C_IMP_LEVEL_IMPERSONATE,
    },
    Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
    Variant::{VARIANT, VT_NULL},
    Wmi::{
        IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
        WBEM_FLAG_RETURN_IMMEDIATELY, WbemLocator,
    },
};
use windows::core::{BSTR, PCWSTR};

struct Apartment(PhantomData<*mut ()>);
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: interfaces drop first. The guard cannot move to a different thread.
        unsafe { CoUninitialize() };
    }
}

pub(crate) struct Local {
    locator: IWbemLocator,
    _apartment: Apartment,
}

impl Local {
    pub(crate) fn connect() -> Option<Self> {
        // SAFETY: workers initialize their own MTA and balance S_OK and S_FALSE.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .ok()?;
        let apartment = Apartment(PhantomData);
        // SAFETY: registered WMI locator, no aggregation, requested IWbemLocator.
        let locator = unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER) }.ok()?;
        Some(Self {
            locator,
            _apartment: apartment,
        })
    }

    pub(crate) fn service(&self, namespace: &'static str) -> Option<IWbemServices> {
        let empty = BSTR::new();
        // SAFETY: fixed local namespace, current identity and live apartment.
        let service = unsafe {
            self.locator
                .ConnectServer(&namespace.into(), &empty, &empty, &empty, 0, &empty, None)
        }
        .ok()?;
        // SAFETY: only this local WMI proxy receives the current caller's identity.
        // Do not change process-wide COM security or supply alternate credentials.
        unsafe {
            CoSetProxyBlanket(
                &service,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )
        }
        .ok()?;
        Some(service)
    }
}

pub(crate) fn visit(
    service: &IWbemServices,
    sql: &'static str,
    limit: usize,
    mut visit: impl FnMut(&IWbemClassObject),
) {
    // SAFETY: live apartment and service, only fixed WQL, valid BSTRs.
    let Ok(rows) = (unsafe {
        service.ExecQuery(
            &"WQL".into(),
            &sql.into(),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )
    }) else {
        return;
    };
    let start = Instant::now();
    for _ in 0..limit {
        if start.elapsed() > Duration::from_secs(2) {
            break;
        }
        let mut row = [None];
        let mut count = 0;
        // SAFETY: Next derives capacity from the single-element output slice.
        if unsafe { rows.Next(250, &mut row, &mut count) }.is_err() || count != 1 {
            break;
        }
        if let Some(obj) = row[0].as_ref() {
            visit(obj);
        }
    }
}

pub(crate) fn property(obj: &IWbemClassObject, key: PCWSTR) -> Option<VARIANT> {
    let mut v = VARIANT::default();
    // SAFETY: all callers use static NUL-terminated property names, VARIANT owns its result.
    unsafe { obj.Get(key, 0, &mut v, None, None) }.ok()?;
    (!v.is_empty() && v.vt() != VT_NULL).then_some(v)
}
