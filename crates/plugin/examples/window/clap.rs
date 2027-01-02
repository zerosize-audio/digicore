//! As much of a CLAP host as it takes to load the plugin through its entry point.

use std::ffi::{CStr, c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::{
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_ON, clap_event_header, clap_event_note,
    clap_input_events, clap_output_events,
};
use clap_sys::ext::gui::{CLAP_EXT_GUI, clap_host_gui};
use clap_sys::ext::latency::{CLAP_EXT_LATENCY, clap_host_latency};
use clap_sys::ext::state::{CLAP_EXT_STATE, clap_plugin_state};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::{CLAP_PROCESS_ERROR, clap_process};
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::CLAP_VERSION;

unsafe extern "C" {
    static clap_entry: clap_plugin_entry;
}

/// Whether the plugin waits for a call on the main thread, and the size its editor asked for:
/// the width in the upper half. There is one host for all instances, which is enough here.
pub static CALLBACK: AtomicBool = AtomicBool::new(false);
pub static RESIZE: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn extension(_: *const clap_host, id: *const c_char) -> *const c_void {
    // SAFETY: the plugin passes a C string.
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_GUI {
        (&raw const HOST_GUI).cast()
    } else if id == CLAP_EXT_LATENCY {
        (&raw const HOST_LATENCY).cast()
    } else {
        null()
    }
}

unsafe extern "C" fn nothing(_: *const clap_host) {}

unsafe extern "C" fn callback(_: *const clap_host) {
    CALLBACK.store(true, Ordering::Release);
}

unsafe extern "C" fn resize(_: *const clap_host, w: u32, h: u32) -> bool {
    RESIZE.store(u64::from(w) << 32 | u64::from(h), Ordering::Release);
    true
}

unsafe extern "C" fn refuse(_: *const clap_host) -> bool {
    false
}

unsafe extern "C" fn closed(_: *const clap_host, _: bool) {}

static HOST_GUI: clap_host_gui = clap_host_gui {
    resize_hints_changed: Some(nothing),
    request_resize: Some(resize),
    request_show: Some(refuse),
    request_hide: Some(refuse),
    closed: Some(closed),
};

static HOST_LATENCY: clap_host_latency = clap_host_latency {
    changed: Some(nothing),
};

static HOST: clap_host = clap_host {
    clap_version: CLAP_VERSION,
    host_data: null_mut(),
    name: c"digicore test host".as_ptr(),
    vendor: c"".as_ptr(),
    url: c"".as_ptr(),
    version: c"1".as_ptr(),
    get_extension: Some(extension),
    request_restart: Some(nothing),
    request_process: Some(nothing),
    request_callback: Some(callback),
};

fn factory() -> &'static clap_plugin_factory {
    // SAFETY: the entry is this crate's own static, and a factory lives as long as the entry.
    unsafe {
        assert!(clap_entry.init.expect("init")(c"".as_ptr()));
        clap_entry.get_factory.expect("get_factory")(CLAP_PLUGIN_FACTORY_ID.as_ptr())
            .cast::<clap_plugin_factory>()
            .as_ref()
            .expect("a plugin factory")
    }
}

pub struct Instance(pub *const clap_plugin);

impl Instance {
    /// An active instance at `sr` that accepts up to 512 frames.
    pub fn new(id: &CStr, sr: f64) -> Self {
        let f = factory();
        // SAFETY: called in the order CLAP asks for, with a host that is static.
        unsafe {
            let p = f.create_plugin.expect("create_plugin")(f, &raw const HOST, id.as_ptr());
            assert!(!p.is_null(), "no plugin {id:?}");
            assert!((*p).init.expect("init")(p));
            assert!((*p).activate.expect("activate")(p, sr, 1, 512));
            assert!((*p).start_processing.expect("start_processing")(p));
            Self(p)
        }
    }

    pub fn extension<T>(&self, id: &CStr) -> Option<&T> {
        // SAFETY: `T` is the type that CLAP gives to `id`, and lives as long as the plugin.
        unsafe {
            (*self.0).get_extension.expect("get_extension")(self.0, id.as_ptr())
                .cast::<T>()
                .as_ref()
        }
    }

    /// What a host does on its main thread between two events.
    pub fn idle(&self) {
        if CALLBACK.swap(false, Ordering::AcqRel) {
            // SAFETY: called on the thread that made the plugin.
            unsafe { (*self.0).on_main_thread.expect("on_main_thread")(self.0) };
        }
    }

    /// Process one block, with a note at its start if there is one.
    pub fn process(&self, frames: usize, note: Option<i16>) {
        unsafe extern "C" fn size(list: *const clap_input_events) -> u32 {
            u32::from(!unsafe { (*list).ctx }.is_null())
        }
        unsafe extern "C" fn get(
            list: *const clap_input_events,
            _: u32,
        ) -> *const clap_event_header {
            unsafe { (*list).ctx.cast() }
        }
        unsafe extern "C" fn push(
            _: *const clap_output_events,
            _: *const clap_event_header,
        ) -> bool {
            true
        }
        let mut event = note.map(|key| clap_event_note {
            header: clap_event_header {
                size: u32::try_from(size_of::<clap_event_note>()).expect("a small struct"),
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_NOTE_ON,
                flags: 0,
            },
            note_id: -1,
            port_index: 0,
            channel: 0,
            key,
            velocity: 0.8,
        });
        let input = clap_input_events {
            ctx: event
                .as_mut()
                .map_or(null_mut(), |e| std::ptr::from_mut(e).cast()),
            size: Some(size),
            get: Some(get),
        };
        let output = clap_output_events {
            ctx: null_mut(),
            try_push: Some(push),
        };
        let mut out = [vec![0.0_f32; frames], vec![0.0_f32; frames]];
        let mut channels = out.each_mut().map(Vec::as_mut_ptr);
        let mut outs = [clap_audio_buffer {
            data32: channels.as_mut_ptr(),
            data64: null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        }];
        let process = clap_process {
            steady_time: -1,
            frames_count: u32::try_from(frames).expect("a short block"),
            transport: null(),
            audio_inputs: null(),
            audio_outputs: outs.as_mut_ptr(),
            audio_inputs_count: 0,
            audio_outputs_count: 1,
            in_events: &raw const input,
            out_events: &raw const output,
        };
        // SAFETY: every pointer above is valid until the call returns.
        let status = unsafe { (*self.0).process.expect("process")(self.0, &raw const process) };
        assert_ne!(status, CLAP_PROCESS_ERROR);
    }

    pub fn save(&self) -> Vec<u8> {
        unsafe extern "C" fn write(s: *const clap_ostream, data: *const c_void, n: u64) -> i64 {
            // SAFETY: `ctx` is the vector below, and `data` holds `n` bytes.
            unsafe {
                let to = &mut *(*s).ctx.cast::<Vec<u8>>();
                to.extend_from_slice(std::slice::from_raw_parts(data.cast(), n as usize));
            }
            n as i64
        }
        let mut to = Vec::<u8>::new();
        let stream = clap_ostream {
            ctx: (&raw mut to).cast(),
            write: Some(write),
        };
        let state: &clap_plugin_state = self.extension(CLAP_EXT_STATE).expect("state");
        // SAFETY: the stream outlives the call.
        assert!(unsafe { state.save.expect("save")(self.0, &raw const stream) });
        to
    }

    pub fn load(&self, bytes: &[u8]) {
        unsafe extern "C" fn read(s: *const clap_istream, data: *mut c_void, n: u64) -> i64 {
            // SAFETY: `ctx` is the slice below, and `data` has room for `n` bytes.
            unsafe {
                let from = &mut *(*s).ctx.cast::<&[u8]>();
                let n = from.len().min(n as usize);
                std::ptr::copy_nonoverlapping(from.as_ptr(), data.cast(), n);
                *from = &from[n..];
                n as i64
            }
        }
        let mut from = bytes;
        let stream = clap_istream {
            ctx: (&raw mut from).cast(),
            read: Some(read),
        };
        let state: &clap_plugin_state = self.extension(CLAP_EXT_STATE).expect("state");
        // SAFETY: the stream outlives the call.
        assert!(unsafe { state.load.expect("load")(self.0, &raw const stream) });
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: the reverse of `new`; nothing uses the plugin afterwards.
        unsafe {
            (*self.0).stop_processing.expect("stop_processing")(self.0);
            (*self.0).deactivate.expect("deactivate")(self.0);
            (*self.0).destroy.expect("destroy")(self.0);
        }
    }
}
