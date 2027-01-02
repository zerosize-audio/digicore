//! Open the plugin's real editor in a window of its own, with a sound running through it.
//!
//! `cargo run --example window -- [seconds]`, Linux with X11 and macOS only. With `check` for the
//! seconds it moves the pointer about and lets it rest, and fails if the editor then stops drawing, or if
//! it, opened again, or an instance with its saved state does not open at the size that the host gave
//! this one.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "window sizes, seconds and short buffers"
)]

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod clap;

#[cfg(any(target_os = "linux", target_os = "macos"))]
type Outcome<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A window of the system that the editor can live in.
#[cfg(any(target_os = "linux", target_os = "macos"))]
trait Desk: Sized {
    fn open(size: (u32, u32)) -> Outcome<Self>;
    fn handle(&self) -> clap_sys::ext::gui::clap_window;
    fn resize(&self, size: (u32, u32)) -> Outcome;
    /// The size of the editor in the window.
    fn editor(&self) -> Outcome<(u32, u32)>;
    /// Move the pointer to this place, as parts of the window from its top left.
    fn point(&self, x: f64, y: f64) -> Outcome;
    /// Let the system work for this long.
    fn run(&self, time: std::time::Duration);
    /// Allow for a computer without a graphics card, such as those that run the checks.
    fn without_graphics_card() {}
}

#[cfg(target_os = "linux")]
mod desk {
    use std::time::Duration;

    use clap_sys::ext::gui::{CLAP_WINDOW_API_X11, clap_window, clap_window_handle};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        AtomEnum, ConfigureWindowAux, ConnectionExt, CreateWindowAux, PropMode, WindowClass,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    use super::{Desk, Outcome};

    pub struct Window {
        x: RustConnection,
        id: u32,
    }

    impl Desk for Window {
        fn open((w, h): (u32, u32)) -> Outcome<Self> {
            let (x, screen) = x11rb::connect(None)?;
            let root = &x.setup().roots[screen];
            let id = x.generate_id()?;
            let (kind, aux) = (WindowClass::INPUT_OUTPUT, CreateWindowAux::new());
            let (depth, visual) = (root.root_depth, root.root_visual);
            x.create_window(
                depth, id, root.root, 0, 0, w as u16, h as u16, 0, kind, visual, &aux,
            )?
            .check()?;
            x.change_property8(
                PropMode::REPLACE,
                id,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                b"digicore",
            )?;
            x.map_window(id)?.check()?;
            Ok(Self { x, id })
        }

        fn handle(&self) -> clap_window {
            let specific = clap_window_handle {
                x11: u64::from(self.id),
            };
            clap_window {
                api: CLAP_WINDOW_API_X11.as_ptr(),
                specific,
            }
        }

        fn resize(&self, (w, h): (u32, u32)) -> Outcome {
            let size = ConfigureWindowAux::new().width(w).height(h);
            Ok(self.x.configure_window(self.id, &size)?.check()?)
        }

        fn editor(&self) -> Outcome<(u32, u32)> {
            let children = self.x.query_tree(self.id)?.reply()?.children;
            let size = self
                .x
                .get_geometry(*children.first().ok_or("no editor")?)?
                .reply()?;
            Ok((size.width.into(), size.height.into()))
        }

        fn point(&self, x: f64, y: f64) -> Outcome {
            let size = self.x.get_geometry(self.id)?.reply()?;
            let [x, y] =
                [(x, size.width), (y, size.height)].map(|(at, of)| (at * f64::from(of)) as i16);
            Ok(self
                .x
                .warp_pointer(x11rb::NONE, self.id, 0, 0, 0, 0, x, y)?
                .check()?)
        }

        fn run(&self, time: Duration) {
            std::thread::sleep(time);
        }
    }
}

#[cfg(target_os = "macos")]
mod desk {
    use std::sync::OnceLock;
    use std::time::Duration;

    use clap_sys::ext::gui::{CLAP_WINDOW_API_COCOA, clap_window, clap_window_handle};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{MainThreadMarker, MainThreadOnly, sel};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent, NSEventMask,
        NSEventModifierFlags, NSEventType, NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize, ns_string};

    use super::{Desk, Outcome};

    type InitFormat =
        unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *const u32) -> *mut AnyObject;
    static INIT_FORMAT: OnceLock<InitFormat> = OnceLock::new();

    /// `-[NSOpenGLPixelFormat initWithAttributes:]`, without the demand for a graphics card.
    unsafe extern "C-unwind" fn init_format(
        this: *mut AnyObject,
        name: Sel,
        wanted: *const u32,
    ) -> *mut AnyObject {
        const ACCELERATED: u32 = 73;
        let mut list = Vec::new();
        // SAFETY: the list ends with a zero, and the original has the same signature.
        unsafe {
            let mut at = wanted;
            while *at != 0 {
                list.extend((*at != ACCELERATED).then_some(*at));
                at = at.add(1);
            }
            list.push(0);
            INIT_FORMAT.get().expect("the original")(this, name, list.as_ptr())
        }
    }

    pub struct Window {
        app: Retained<NSApplication>,
        window: Retained<NSWindow>,
    }

    impl Desk for Window {
        fn open((w, h): (u32, u32)) -> Outcome<Self> {
            let main = MainThreadMarker::new().ok_or("not on the main thread")?;
            let app = NSApplication::sharedApplication(main);
            app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
            app.finishLaunching();
            let rect = NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(f64::from(w), f64::from(h)),
            );
            // SAFETY: it is not released when closed, so that `Retained` is its only owner.
            let window = unsafe {
                let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(main),
                    rect,
                    NSWindowStyleMask::Titled,
                    NSBackingStoreType::Buffered,
                    false,
                );
                window.setReleasedWhenClosed(false);
                window
            };
            window.setTitle(ns_string!("digicore"));
            window.makeKeyAndOrderFront(None);
            Ok(Self { app, window })
        }

        fn without_graphics_card() {
            let format = AnyClass::get(c"NSOpenGLPixelFormat").expect("AppKit has it");
            let init = format
                .instance_method(sel!(initWithAttributes:))
                .expect("and its init");
            // SAFETY: both have the signature of `initWithAttributes:`. No window is open yet.
            unsafe {
                INIT_FORMAT
                    .get_or_init(|| std::mem::transmute::<Imp, InitFormat>(init.implementation()));
                init.set_implementation(std::mem::transmute::<InitFormat, Imp>(init_format));
            }
        }

        fn handle(&self) -> clap_window {
            let view = self.window.contentView().expect("a window has a view");
            let specific = clap_window_handle {
                cocoa: Retained::as_ptr(&view).cast_mut().cast(),
            };
            clap_window {
                api: CLAP_WINDOW_API_COCOA.as_ptr(),
                specific,
            }
        }

        fn resize(&self, (w, h): (u32, u32)) -> Outcome {
            self.window
                .setContentSize(NSSize::new(f64::from(w), f64::from(h)));
            Ok(())
        }

        fn editor(&self) -> Outcome<(u32, u32)> {
            let view = self.window.contentView().ok_or("no view")?;
            let size = view
                .subviews()
                .firstObject()
                .ok_or("no editor")?
                .frame()
                .size;
            Ok((size.width as u32, size.height as u32))
        }

        fn point(&self, x: f64, y: f64) -> Outcome {
            let view = self.window.contentView().ok_or("no view")?;
            let size = view.frame().size;
            let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                NSEventType::MouseMoved,
                NSPoint::new(x * size.width, (1.0 - y) * size.height),
                NSEventModifierFlags::empty(),
                0.0,
                self.window.windowNumber(),
                None,
                0,
                0,
                0.0,
            )
            .ok_or("no event")?;
            // Straight to the editor: the system sends it only what the real pointer does.
            view.subviews()
                .firstObject()
                .ok_or("no editor")?
                .mouseMoved(&event);
            Ok(())
        }

        fn run(&self, time: Duration) {
            let until = NSDate::dateWithTimeIntervalSinceNow(time.as_secs_f64());
            // SAFETY: the mode is a constant of the system.
            let mode = unsafe { NSDefaultRunLoopMode };
            while let Some(event) = self.app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&until),
                mode,
                true,
            ) {
                self.app.sendEvent(&event);
            }
        }
    }
}

#[cfg(target_os = "linux")]
const API: &std::ffi::CStr = clap_sys::ext::gui::CLAP_WINDOW_API_X11;
#[cfg(target_os = "macos")]
const API: &std::ffi::CStr = clap_sys::ext::gui::CLAP_WINDOW_API_COCOA;

/// Use another folder for data than the user's. Call it before there are threads.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn leave_the_user_alone() {
    let home = std::env::temp_dir().join(format!("window check {}", std::process::id()));
    let name = if cfg!(target_os = "macos") {
        "HOME"
    } else {
        "XDG_DATA_HOME"
    };
    // SAFETY: there are no other threads yet.
    unsafe { std::env::set_var(name, home) };
}

/// The seconds in which the check counts frames. The pointer is at rest by then.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const COUNTED: std::ops::Range<usize> = 3..6;

/// Fail if the editor drew too little. `marks` has the frames that there were at the start of each second.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn still_draws(marks: &[u32]) -> Outcome {
    let counts: Vec<u32> = marks.windows(2).map(|m| m[1] - m[0]).collect();
    println!(
        "frames in each second: {counts:?}, with the pointer at rest from {}",
        COUNTED.start
    );
    // Slow machines without a graphics card draw few, but must not stop.
    if counts[COUNTED].iter().any(|&n| n < 4) {
        return Err("the editor stopped drawing".into());
    }
    Ok(())
}

/// Resize the editor of `p` as a host does when the user drags the edge of the window.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn drag_edge(
    window: &desk::Window,
    p: &clap::Instance,
    gui: &clap_sys::ext::gui::clap_plugin_gui,
    size: (u32, u32),
) -> Outcome {
    window.resize(size)?;
    // SAFETY: the editor of `p` is open, and this is the thread that made it.
    unsafe { gui.set_size.expect("set_size")(p.0, size.0, size.1) };
    for _ in 0..200 {
        window.run(std::time::Duration::from_millis(10));
        p.idle();
    }
    Ok(())
}

/// Open the editor of `p` and close it again. Fail unless the host is told `size` at every point, the
/// editor has it, and asks for no other.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn opens_at(p: &clap::Instance, size: (u32, u32)) -> Outcome {
    use std::sync::atomic::Ordering;

    use clap_sys::ext::gui::{CLAP_EXT_GUI, clap_plugin_gui};

    let gui: &clap_plugin_gui = p.extension(CLAP_EXT_GUI).ok_or("no editor")?;
    let told = || {
        let (mut w, mut h) = (0, 0);
        // SAFETY: this is the thread that made the plugin.
        assert!(unsafe { gui.get_size.expect("get_size")(p.0, &raw mut w, &raw mut h) });
        (w, h)
    };
    clap::RESIZE.store(0, Ordering::Release);
    // SAFETY: called in the order CLAP asks for, on the thread that made the plugin. The window
    // outlives the editor.
    let (first, real, last) = unsafe {
        assert!(gui.create.expect("create")(p.0, API.as_ptr(), false));
        let first = told();
        let window = <desk::Window as Desk>::open(first)?;
        let parent = window.handle();
        assert!(gui.set_parent.expect("set_parent")(p.0, &raw const parent));
        gui.show.expect("show")(p.0);
        for _ in 0..100 {
            window.run(std::time::Duration::from_millis(10));
            p.idle();
        }
        let (real, last) = (window.editor()?, told());
        gui.destroy.expect("destroy")(p.0);
        (first, real, last)
    };
    println!("  told {first:?}, is {real:?}, then told {last:?}");
    // On a fine display it is told its size once more, when the window gets to know the display.
    let asked = clap::RESIZE.load(Ordering::Acquire);
    if asked != 0 && asked != u64::from(size.0) << 32 | u64::from(size.1) {
        let (w, h) = (asked >> 32, asked as u32);
        return Err(format!("it asked for {w}x{h} where it opened at {size:?}").into());
    }
    if [first, real, last] != [size; 3] {
        return Err("the size of the window was not kept".into());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn main() -> Outcome {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use clap::Instance;
    use clap_sys::ext::gui::{CLAP_EXT_GUI, clap_plugin_gui};
    use desk::Window;
    use digicore_plugin::ui::window::FRAMES;

    /// The check: when the pointer goes where.
    const MOVES: [(f64, (f64, f64)); 2] = [(1.0, (0.955, 0.03)), (1.5, (0.5, 0.885))];
    /// The size that the host then gives the window.
    const OTHER: (u32, u32) = (1120, 840);
    const ID: &std::ffi::CStr = c"com.zerosize.digicore";

    let word = std::env::args().nth(1);
    let is_check = word.as_deref() == Some("check");
    let seconds = match word {
        Some(s) if !is_check => s.parse()?,
        _ if is_check => COUNTED.end as f64,
        _ => 60.0,
    };
    if is_check {
        leave_the_user_alone();
        Window::without_graphics_card();
    }
    let p = Instance::new(ID, 48_000.0);
    let gui: &clap_plugin_gui = p.extension(CLAP_EXT_GUI).ok_or("no editor")?;

    let (mut w, mut h) = (0, 0);
    // SAFETY: called in the order CLAP asks for, on the thread that made the plugin.
    unsafe {
        assert!(gui.create.expect("create")(p.0, API.as_ptr(), false));
        assert!(gui.get_size.expect("get_size")(p.0, &raw mut w, &raw mut h));
    }
    println!("the editor asks for {w}x{h}");
    let window = Window::open((w, h))?;
    let parent = window.handle();
    // SAFETY: as above, and the window outlives the editor.
    unsafe {
        assert!(gui.set_parent.expect("set_parent")(p.0, &raw const parent));
        gui.show.expect("show")(p.0);
    }

    // The audio on this thread too, in real time.
    let start = Instant::now();
    let mut moves = MOVES.iter().filter(|_| is_check).peekable();
    // The frames that there were at the start of each second.
    let mut marks: Vec<u32> = Vec::new();
    let mut block = 0_u32;
    loop {
        let now = start.elapsed().as_secs_f64();
        if marks.len() <= now as usize {
            marks.resize(now as usize + 1, FRAMES.load(Ordering::Relaxed));
        }
        if now >= seconds {
            break;
        }
        if let Some((_, (x, y))) = moves.next_if(|(when, _)| *when <= now) {
            window.point(*x, *y)?;
        }
        let at = f64::from(block) * 512.0 / 48_000.0;
        if at > now {
            window.run(Duration::from_secs_f64(at - now));
            continue;
        }
        // What a slow frame made late is left out, so that the system gets its time.
        block = (now * 48_000.0 / 512.0) as u32 + 1;
        let note = block.is_multiple_of(50).then_some(48);
        p.process(512, note);
        p.idle();
        let size = clap::RESIZE.swap(0, Ordering::AcqRel);
        if size != 0 {
            let (w, h) = ((size >> 32) as u32, size as u32);
            println!("the editor asks for {w}x{h}");
            window.resize((w, h))?;
            // SAFETY: the editor was made above, on this thread.
            unsafe { gui.set_size.expect("set_size")(p.0, w, h) };
        }
    }
    let frames = FRAMES.load(Ordering::Relaxed);
    if is_check {
        drag_edge(&window, &p, gui, OTHER)?;
    }
    // SAFETY: the editor was made above.
    unsafe { gui.destroy.expect("destroy")(p.0) };
    println!("closed after {frames} frames");
    if is_check {
        still_draws(&marks)?;
        println!("this instance again:");
        opens_at(&p, OTHER)?;
        println!("another instance with the saved state:");
        let next = Instance::new(ID, 48_000.0);
        next.load(&p.save());
        opens_at(&next, OTHER)?;
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn main() {
    eprintln!("this example needs X11 or macOS");
}
