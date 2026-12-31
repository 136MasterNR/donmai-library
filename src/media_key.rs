//! The keyboard's Play/Pause media key, taken only while a video is open in a viewer and the app has the focus. egui does not report media
//! keys, so it is registered with Windows as a hot key, which also takes it from every other app. Dropping the
//! `Hold` gives it back. Elsewhere than on Windows nothing is taken.
use eframe::egui;

#[cfg(windows)]
pub use windows::Hold;

#[cfg(windows)]
mod windows {
    use super::egui;
    use std::{ffi::c_void, ptr::null_mut, sync::{atomic::{AtomicU32, Ordering}, mpsc, Arc}, thread::JoinHandle};

    /// Windows' MSG.
    // Windows writes all of it; only the message number is read.
    #[allow(dead_code)]
    #[repr(C)]
    struct Msg { window: *mut c_void, message: u32, wparam: usize, lparam: isize, time: u32, x: i32, y: i32 }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterHotKey(window: *mut c_void, id: i32, modifiers: u32, key: u32) -> i32;
        fn UnregisterHotKey(window: *mut c_void, id: i32) -> i32;
        fn GetMessageW(msg: *mut Msg, window: *mut c_void, first: u32, last: u32) -> i32;
        fn PeekMessageW(msg: *mut Msg, window: *mut c_void, first: u32, last: u32, remove: u32) -> i32;
        fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
        fn SetTimer(window: *mut c_void, id: usize, milliseconds: u32, callback: *const c_void) -> usize;
        fn KillTimer(window: *mut c_void, id: usize) -> i32;
        fn GetForegroundWindow() -> *mut c_void;
        fn GetWindowThreadProcessId(window: *mut c_void, process: *mut u32) -> u32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
        fn GetCurrentProcessId() -> u32;
    }

    const WM_QUIT: u32 = 0x0012;
    const WM_TIMER: u32 = 0x0113;
    const WM_HOTKEY: u32 = 0x0312;
    /// Holding the key down counts once.
    const MOD_NOREPEAT: u32 = 0x4000;
    const VK_MEDIA_PLAY_PAUSE: u32 = 0xB3;
    const ID: i32 = 1;
    /// How often the focus is looked at, in milliseconds. The key is also asked for again this often while another
    /// app has it.
    const CHECK: u32 = 100;

    /// The key, whenever the app has the focus, for as long as this lives.
    pub struct Hold { presses: Arc<AtomicU32>, thread: Option<(u32, JoinHandle<()>)> }

    impl Hold {
        pub fn new(ctx: &egui::Context) -> Hold {
            let presses = Arc::new(AtomicU32::new(0));
            let (count, ctx) = (presses.clone(), ctx.clone());
            let (tx, rx) = mpsc::channel();
            // A hot key belongs to the thread that registers it, so one thread does all of this.
            let thread = std::thread::spawn(move || listen(&tx, &count, &ctx));
            Hold { presses, thread: rx.recv().ok().map(|id| (id, thread)) }
        }

        /// Whether the presses since the last call amount to a change between playing and paused.
        pub fn toggled(&self) -> bool { self.presses.swap(0, Ordering::Relaxed) % 2 == 1 }
    }

    impl Drop for Hold {
        /// Waits for the thread, so that the key is free again on return.
        fn drop(&mut self) {
            let Some((id, thread)) = self.thread.take() else { return };
            // SAFETY: posting a message passes no pointers.
            if unsafe { PostThreadMessageW(id, WM_QUIT, 0, 0) } != 0 { let _ = thread.join(); }
        }
    }

    /// Whether the window in front is one of this app's.
    fn focused() -> bool {
        let mut process = 0;
        // SAFETY: a window that has gone, or none, leaves `process` as it is.
        unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
            process == GetCurrentProcessId()
        }
    }

    /// Takes the key or gives it back, to match the focus. Returns whether it is now held. Must run on the thread
    /// that listens.
    fn follow_focus(held: bool) -> bool {
        let wanted = focused();
        if wanted == held { return held; }
        // SAFETY: no pointers but a null window, which means this thread.
        unsafe {
            if wanted { RegisterHotKey(null_mut(), ID, MOD_NOREPEAT, VK_MEDIA_PLAY_PAUSE) != 0 }
            else { UnregisterHotKey(null_mut(), ID) == 0 }
        }
    }

    fn listen(ready: &mpsc::Sender<u32>, presses: &AtomicU32, ctx: &egui::Context) {
        let mut msg = Msg { window: null_mut(), message: 0, wparam: 0, lparam: 0, time: 0, x: 0, y: 0 };
        // SAFETY: `msg` is a valid MSG to write to, and a null window means this thread's own messages.
        unsafe {
            // Makes the thread's message queue, so that WM_QUIT can be posted as soon as the ID is known.
            PeekMessageW(&mut msg, null_mut(), 0, 0, 0);
            let _ = ready.send(GetCurrentThreadId());
            let mut held = follow_focus(false);
            // Checked here and not by the app's frames, which may stop while it is out of sight.
            let timer = SetTimer(null_mut(), 0, CHECK, std::ptr::null());
            // Zero is WM_QUIT, and -1 an error.
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY {
                    presses.fetch_add(1, Ordering::Relaxed);
                    ctx.request_repaint();
                } else if msg.message == WM_TIMER {
                    held = follow_focus(held);
                }
            }
            if timer != 0 { KillTimer(null_mut(), timer); }
            if held { UnregisterHotKey(null_mut(), ID); }
        }
    }
}

#[cfg(not(windows))]
pub struct Hold;

#[cfg(not(windows))]
impl Hold {
    pub fn new(_ctx: &egui::Context) -> Hold { Hold }
    pub fn toggled(&self) -> bool { false }
}
