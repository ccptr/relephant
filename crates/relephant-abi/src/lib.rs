//! Raw `#[repr(C)]` mirror of `include/relephant/provider.h`.
//!
//! This crate has no logic. The header is the source of truth; see it for
//! the lifecycle, threading and memory contracts. Layout is checked against
//! a C compiler in the `relephant` crate's tests.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_void};

pub const RELEPHANT_ABI_VERSION: u32 = 1;
pub const RELEPHANT_PROVIDER_ENTRY: &[u8] = b"relephant_provider_v1\0";

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct el_str {
    pub ptr: *const c_char,
    pub len: usize,
}

impl el_str {
    pub const EMPTY: el_str = el_str {
        ptr: std::ptr::null(),
        len: 0,
    };

    pub fn new(s: &str) -> el_str {
        el_str {
            ptr: s.as_ptr().cast(),
            len: s.len(),
        }
    }

    /// # Safety
    /// `ptr` must point to `len` readable bytes for the chosen lifetime.
    /// Invalid UTF-8 is replaced lossily (returns an owned string then).
    pub unsafe fn as_str<'a>(&self) -> std::borrow::Cow<'a, str> {
        if self.ptr.is_null() || self.len == 0 {
            return std::borrow::Cow::Borrowed("");
        }
        let bytes = unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) };
        String::from_utf8_lossy(bytes)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct el_str_list {
    pub ptr: *const el_str,
    pub len: usize,
}

impl el_str_list {
    pub const EMPTY: el_str_list = el_str_list {
        ptr: std::ptr::null(),
        len: 0,
    };

    /// # Safety
    /// Same as [`el_str::as_str`] for every element.
    pub unsafe fn to_vec(&self) -> Vec<String> {
        if self.ptr.is_null() || self.len == 0 {
            return Vec::new();
        }
        let items = unsafe { std::slice::from_raw_parts(self.ptr, self.len) };
        items
            .iter()
            .map(|s| unsafe { s.as_str() }.into_owned())
            .collect()
    }
}

pub type el_log_level = u32;
pub const EL_LOG_ERROR: el_log_level = 1;
pub const EL_LOG_WARN: el_log_level = 2;
pub const EL_LOG_INFO: el_log_level = 3;
pub const EL_LOG_DEBUG: el_log_level = 4;
pub const EL_LOG_TRACE: el_log_level = 5;

pub const EL_ITEM_REGULAR: u32 = 0;
pub const EL_ITEM_FILE: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct el_fuzzy_info {
    pub start: i32,
    pub field: el_str,
    pub positions: *const i32,
    pub positions_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct el_item {
    pub identifier: el_str,
    pub text: el_str,
    pub subtext: el_str,
    pub icon: el_str,
    pub provider: el_str,
    pub score: i32,
    pub type_: u32,
    pub mimetype: el_str,
    pub preview: el_str,
    pub preview_type: el_str,
    pub state: el_str_list,
    pub actions: el_str_list,
    pub fuzzy: *const el_fuzzy_info,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct el_match {
    pub score: i32,
    pub start: i32,
    pub positions_len: usize,
}

pub const EL_SPAWN_TERMINAL: u32 = 1 << 0;
pub const EL_SPAWN_NO_PREFIX: u32 = 1 << 1;
pub const EL_SPAWN_WAIT: u32 = 1 << 2;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct el_spawn {
    pub command: el_str,
    pub cwd: el_str,
    pub flags: u32,
}

#[repr(C)]
pub struct el_host {
    pub abi_version: u32,
    pub struct_size: u32,
    pub data: *mut c_void,
    pub config_path: el_str,
    pub cache_dir: el_str,
    pub log: unsafe extern "C" fn(data: *mut c_void, level: el_log_level, message: el_str),
    pub notify_updated: unsafe extern "C" fn(data: *mut c_void, value: el_str),
    pub push_async_item: unsafe extern "C" fn(
        data: *mut c_void,
        conn_id: u64,
        query: el_str,
        item: *const el_item,
    ) -> bool,
    pub fuzzy_match: unsafe extern "C" fn(
        data: *mut c_void,
        query: el_str,
        target: el_str,
        exact: bool,
        out: *mut el_match,
        positions: *mut i32,
        positions_cap: usize,
    ) -> bool,
    pub spawn: unsafe extern "C" fn(data: *mut c_void, spawn: *const el_spawn) -> i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct el_query {
    pub query: el_str,
    pub exact: bool,
    pub single: bool,
    pub conn_id: u64,
}

#[repr(C)]
pub struct el_item_sink {
    pub ctx: *mut c_void,
    pub push: unsafe extern "C" fn(ctx: *mut c_void, item: *const el_item),
    pub cancelled: unsafe extern "C" fn(ctx: *mut c_void) -> bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct el_activate {
    pub identifier: el_str,
    pub action: el_str,
    pub query: el_str,
    pub arguments: el_str,
    pub single: bool,
    pub conn_id: u64,
}

#[repr(C)]
pub struct el_state_sink {
    pub ctx: *mut c_void,
    pub push_state: unsafe extern "C" fn(ctx: *mut c_void, state: el_str),
    pub push_action: unsafe extern "C" fn(ctx: *mut c_void, action: el_str),
}

pub const EL_OK: u32 = 0;
pub const EL_ERR_UNKNOWN_ACTION: u32 = 1;
pub const EL_ERR_UNKNOWN_ITEM: u32 = 2;
pub const EL_ERR_FAILED: u32 = 3;
pub const EL_ERR_PANIC: u32 = 4;

#[repr(C)]
pub struct el_provider {
    pub abi_version: u32,
    pub struct_size: u32,
    pub name: *const c_char,
    pub name_pretty: *const c_char,
    pub available: Option<unsafe extern "C" fn() -> bool>,
    pub create: Option<unsafe extern "C" fn(host: *const el_host) -> *mut c_void>,
    pub destroy: Option<unsafe extern "C" fn(this: *mut c_void)>,
    pub icon: Option<unsafe extern "C" fn(this: *mut c_void) -> el_str>,
    pub hidden: Option<unsafe extern "C" fn(this: *mut c_void) -> bool>,
    pub query: Option<
        unsafe extern "C" fn(this: *mut c_void, query: *const el_query, sink: *mut el_item_sink),
    >,
    pub activate:
        Option<unsafe extern "C" fn(this: *mut c_void, activation: *const el_activate) -> u32>,
    pub state:
        Option<unsafe extern "C" fn(this: *mut c_void, provider: el_str, sink: *mut el_state_sink)>,
}

// The descriptor is immutable static data.
unsafe impl Sync for el_provider {}

pub type el_provider_entry_fn = unsafe extern "C" fn() -> *const el_provider;
