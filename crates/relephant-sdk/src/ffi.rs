//! C trampolines used by [`export_provider!`](crate::export_provider).
//! Every entry point traps panics so they never unwind into the host.

use crate::abi::{self, el_str};
use crate::{Activation, Host, ItemSink, Provider, Query};
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

struct Instance<P> {
    provider: P,
    host: Host,
}

fn panic_message(e: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = e.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = e.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// Run `f`, logging and swallowing a panic. Returns `None` on panic.
fn guard<R>(host: Option<Host>, what: &str, f: impl FnOnce() -> R) -> Option<R> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => Some(r),
        Err(e) => {
            let msg = format!("panic in {what}: {}", panic_message(&*e));
            match host {
                Some(h) => h.error(&msg),
                None => eprintln!("{msg}"),
            }
            None
        }
    }
}

unsafe fn instance<'a, P>(this: *mut c_void) -> &'a Instance<P> {
    unsafe { &*(this as *const Instance<P>) }
}

pub unsafe extern "C" fn available<P: Provider>() -> bool {
    guard(None, "available", P::available).unwrap_or(false)
}

pub unsafe extern "C" fn create<P: Provider>(host: *const abi::el_host) -> *mut c_void {
    if host.is_null() {
        return std::ptr::null_mut();
    }
    let h = unsafe { &*host };
    if h.abi_version != abi::RELEPHANT_ABI_VERSION
        || (h.struct_size as usize) < std::mem::size_of::<abi::el_host>()
    {
        eprintln!("relephant-sdk: incompatible host ABI {}", h.abi_version);
        return std::ptr::null_mut();
    }
    let host = unsafe { Host::from_raw(host) };
    match guard(Some(host), "create", || P::new(host)) {
        Some(Ok(provider)) => Box::into_raw(Box::new(Instance { provider, host })).cast(),
        Some(Err(e)) => {
            host.error(format!("create failed: {e}"));
            std::ptr::null_mut()
        }
        None => std::ptr::null_mut(),
    }
}

pub unsafe extern "C" fn destroy<P: Provider>(this: *mut c_void) {
    if this.is_null() {
        return;
    }
    let boxed = unsafe { Box::from_raw(this as *mut Instance<P>) };
    let host = boxed.host;
    guard(Some(host), "destroy", move || drop(boxed));
}

pub unsafe extern "C" fn icon<P: Provider>(this: *mut c_void) -> el_str {
    let inst = unsafe { instance::<P>(this) };
    // The &str borrows from the instance, which outlives this call as the
    // ABI requires (valid until destroy).
    guard(Some(inst.host), "icon", || {
        el_str::new(inst.provider.icon())
    })
    .unwrap_or(el_str::EMPTY)
}

pub unsafe extern "C" fn hidden<P: Provider>(this: *mut c_void) -> bool {
    let inst = unsafe { instance::<P>(this) };
    guard(Some(inst.host), "hidden", || inst.provider.hidden()).unwrap_or(false)
}

pub unsafe extern "C" fn query<P: Provider>(
    this: *mut c_void,
    q: *const abi::el_query,
    sink: *mut abi::el_item_sink,
) {
    let inst = unsafe { instance::<P>(this) };
    let (q, sink) = unsafe { (&*q, &mut *sink) };
    let text = unsafe { q.query.as_str() };
    let query = Query {
        text: &text,
        exact: q.exact,
        single: q.single,
        conn_id: q.conn_id,
    };
    let mut sink = ItemSink { raw: sink };
    guard(Some(inst.host), "query", || {
        inst.provider.query(&query, &mut sink)
    });
}

pub unsafe extern "C" fn activate<P: Provider>(
    this: *mut c_void,
    a: *const abi::el_activate,
) -> u32 {
    let inst = unsafe { instance::<P>(this) };
    let a = unsafe { &*a };
    let (identifier, action, query, arguments) = unsafe {
        (
            a.identifier.as_str(),
            a.action.as_str(),
            a.query.as_str(),
            a.arguments.as_str(),
        )
    };
    let activation = Activation {
        identifier: &identifier,
        action: &action,
        query: &query,
        arguments: &arguments,
        single: a.single,
        conn_id: a.conn_id,
    };
    match guard(Some(inst.host), "activate", || {
        inst.provider.activate(&activation)
    }) {
        Some(Ok(())) => abi::EL_OK,
        Some(Err(e)) => {
            if let crate::ActivateError::Failed(msg) = &e {
                inst.host
                    .error(format!("activate {identifier} ({action}): {msg}"));
            }
            e.status()
        }
        None => abi::EL_ERR_PANIC,
    }
}

pub unsafe extern "C" fn state<P: Provider>(
    this: *mut c_void,
    provider: el_str,
    sink: *mut abi::el_state_sink,
) {
    let inst = unsafe { instance::<P>(this) };
    let sink = unsafe { &mut *sink };
    let provider = unsafe { provider.as_str() };
    if let Some(state) = guard(Some(inst.host), "state", || inst.provider.state(&provider)) {
        for s in &state.states {
            unsafe { (sink.push_state)(sink.ctx, el_str::new(s)) }
        }
        for a in &state.actions {
            unsafe { (sink.push_action)(sink.ctx, el_str::new(a)) }
        }
    }
}
