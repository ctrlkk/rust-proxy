//! The background process owns an invisible native window and the tray icon.
mod popup;
use crate::engine::{Action, State};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::Cell,
    hash::{DefaultHasher, Hash, Hasher},
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    w,
};

const CALLBACK: u32 = WM_APP + 471;
const OPEN: u32 = WM_APP + 472;
const EXIT: u32 = WM_APP + 473;
const UPDATE: u32 = WM_APP + 474;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
#[derive(Default, Clone, Copy, PartialEq)]
struct View {
    dark: bool,
    busy: bool,
    running: bool,
    system: bool,
    tun: bool,
    active_system: bool,
    active_tun: bool,
}
impl View {
    fn appearance(self) -> ([u8; 3], &'static str) {
        match (self.active_system, self.active_tun) {
            (false, false) => ([116, 130, 146], "代理与 TUN 未启用"),
            (true, false) => ([0, 155, 119], "系统代理"),
            (false, true) => ([44, 124, 237], "TUN"),
            (true, true) => ([146, 88, 227], "系统代理 + TUN"),
        }
    }
}
thread_local! {
    static KEEP_DRAFT: Cell<bool> = const { Cell::new(false) };
    static WINDOW: Cell<HWND> = const { Cell::new(null_mut()) };
    static VIEW: Cell<View> = Cell::default();
    static SIGNALS: std::cell::OnceCell<Signals> = const { std::cell::OnceCell::new() };
}
fn snapshot(s: &State) -> View {
    View {
        running: s.running,
        system: s.switches.system,
        tun: if s.running { s.tun } else { s.switches.tun },
        active_system: s.running && s.system,
        active_tun: s.running && s.tun,
        ..View::default()
    }
}
pub fn sync(dark: bool, s: &State, busy: bool) {
    update(View {
        dark,
        busy,
        ..snapshot(s)
    });
}
fn update(v: View) {
    let old = VIEW.replace(v);
    let h = WINDOW.get();
    if !h.is_null()
        && (old.appearance() != v.appearance() || old.running != v.running)
        && !icon(h, NIM_MODIFY)
    {
        icon(h, NIM_ADD);
    }
}
pub fn keep_draft(value: bool) {
    KEEP_DRAFT.set(value);
}

#[test]
fn tray_uses_effective_status_for_four_distinct_colors() {
    let mut state = State::default();
    state.switches.system = true;
    state.switches.tun = true;
    sync(false, &state, false);
    assert_eq!(VIEW.get().appearance(), View::default().appearance());
    let mut colors = std::collections::HashSet::new();
    state.running = true;
    for (system, tun) in [(false, false), (true, false), (false, true), (true, true)] {
        state.system = system;
        state.tun = tun;
        sync(false, &state, false);
        assert!(colors.insert(VIEW.get().appearance().0));
    }
    VIEW.set(View::default());
}

fn marker() -> Vec<u16> {
    let mut hash = DefaultHasher::new();
    std::env::var_os("LOCALAPPDATA").hash(&mut hash);
    format!("RustProxy.Main.{:x}\0", hash.finish())
        .encode_utf16()
        .collect()
}
pub fn reopen() -> bool {
    notify_instance(false)
}
pub(super) fn notify_instance(exit: bool) -> bool {
    let key = marker();
    unsafe {
        let mut h = null_mut();
        loop {
            h = FindWindowExW(null_mut(), h, std::ptr::null(), w!("Rust Proxy"));
            if h.is_null() {
                return false;
            }
            if !GetPropW(h, key.as_ptr()).is_null() {
                if exit {
                    return PostMessageW(h, EXIT, 0, 0) != 0;
                }
                return std::env::args_os()
                    .nth(1)
                    .is_some_and(|arg| arg == "--autostart")
                    || PostMessageW(h, OPEN, 0, 0) != 0;
            }
        }
    }
}
use super::host::Signal;
#[derive(Clone)]
pub(super) struct Signals(usize, std::sync::mpsc::Sender<Signal>);
impl Signals {
    pub fn send(&self, signal: Signal) -> bool {
        self.1.send(signal).is_ok() && unsafe { PostMessageW(self.0 as HWND, UPDATE, 0, 0) != 0 }
    }
}
fn signal(s: Signal) {
    SIGNALS.with(|cell| {
        if let Some(tx) = cell.get() {
            tx.send(s);
        }
    });
}
pub(super) fn install(tx: std::sync::mpsc::Sender<Signal>) -> anyhow::Result<(Signals, bool)> {
    unsafe {
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("Rust Proxy"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            std::ptr::null(),
        );
        anyhow::ensure!(!h.is_null(), "无法创建托盘窗口");
        let restart = RegisterWindowMessageW(w!("TaskbarCreated"));
        anyhow::ensure!(
            restart != 0
                && SetWindowSubclass(h, Some(proc), 1, restart as usize) != 0
                && SetPropW(h, marker().as_ptr(), h) != 0,
            "无法初始化托盘"
        );
        WINDOW.set(h);
        let signals = Signals(h as usize, tx);
        SIGNALS.with(|c| {
            let _ = c.set(signals.clone());
        });
        Ok((signals, icon(h, NIM_ADD)))
    }
}
pub(super) fn pump() -> bool {
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
            return false;
        }
        if msg.message != UPDATE || msg.hwnd != WINDOW.get() {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        true
    }
}
pub(super) fn uninstall() {
    unsafe {
        DestroyWindow(WINDOW.get());
    }
}
pub(super) fn attach(
    cc: &eframe::CreationContext<'_>,
    position: Option<[i32; 2]>,
) -> anyhow::Result<usize> {
    let RawWindowHandle::Win32(win) = cc
        .window_handle()
        .map_err(|_| anyhow::anyhow!("无法获取窗口"))?
        .as_raw()
    else {
        anyhow::bail!("无法获取窗口")
    };
    let h = win.hwnd.get() as HWND;
    if let Some(pos) = position {
        restore_position(h, pos);
    }
    unsafe {
        anyhow::ensure!(
            SetWindowSubclass(h, Some(desktop_proc), 1, 0) != 0,
            "无法初始化窗口"
        );
    }
    Ok(h as usize)
}
// Move before the first frame and before maximizing. Physical coordinates avoid
// applying the primary display's scale to a window on another monitor.
fn restore_position(h: HWND, [x, y]: [i32; 2]) {
    use windows_sys::Win32::Graphics::Gdi::*;
    unsafe {
        let mut frame: RECT = std::mem::zeroed();
        if GetWindowRect(h, &mut frame) == 0 {
            return;
        }
        let title = RECT {
            left: x,
            top: y,
            right: x.saturating_add(frame.right - frame.left),
            bottom: y.saturating_add(32),
        };
        let monitor = MonitorFromRect(&title, MONITOR_DEFAULTTONULL);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of_val(&info) as u32;
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let work = info.rcWork;
        // Keep Windows' default placement if the title bar is inaccessible.
        if title.right.min(work.right).saturating_sub(x.max(work.left)) < 128
            || title
                .bottom
                .min(work.bottom)
                .saturating_sub(y.max(work.top))
                < 16
        {
            return;
        }
        SetWindowPos(
            h,
            null_mut(),
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}
fn icon(h: HWND, op: u32) -> bool {
    unsafe {
        let mut data: NOTIFYICONDATAW = std::mem::zeroed();
        data.cbSize = std::mem::size_of_val(&data) as u32;
        data.hWnd = h;
        data.uID = 1;
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = CALLBACK;
        if op == NIM_DELETE {
            return Shell_NotifyIconW(op, &data) != 0;
        }
        let v = VIEW.get();
        let (color, status) = v.appearance();
        let mut pixels = super::design::app_icon().rgba;
        for px in pixels.chunks_exact_mut(4) {
            // Red is zero on teal and 255 on the white plane. Preserve
            // antialiased edges while converting to premultiplied BGRA.
            let white = u32::from(px[0]);
            let alpha = u32::from(px[3]);
            for (channel, base) in px[..3].iter_mut().zip(color.into_iter().rev()) {
                let value = white * 255 + (255 - white) * u32::from(base);
                *channel = ((value * alpha + 32512) / 65025) as u8;
            }
        }
        let owned = CreateIcon(
            null_mut(),
            64,
            64,
            1,
            32,
            [0u8; 512].as_ptr(),
            pixels.as_ptr(),
        );
        data.hIcon = owned;
        if data.hIcon.is_null() {
            data.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        }
        let tip = format!(
            "Rust Proxy · {}",
            if v.running { status } else { "内核已停止" }
        );
        for (dst, c) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
            *dst = c;
        }
        let ok = Shell_NotifyIconW(op, &data) != 0;
        if !owned.is_null() {
            DestroyIcon(owned);
        }
        ok
    }
}
pub(super) fn desktop(pid: u32, handle: usize, exit: bool) {
    unsafe {
        let h = handle as HWND;
        let mut owner = 0;
        GetWindowThreadProcessId(h, &mut owner);
        if owner == pid {
            if !exit {
                AllowSetForegroundWindow(pid);
            }
            PostMessageW(h, if exit { EXIT } else { OPEN }, 0, 0);
        }
    }
}
pub(super) fn error(text: &str) {
    let text: Vec<_> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(null_mut(), text.as_ptr(), w!("Rust Proxy"), MB_ICONERROR);
    }
}
fn show(h: HWND) {
    unsafe {
        ShowWindow(
            h,
            if IsIconic(h) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        SetForegroundWindow(h);
    }
}
fn menu(h: HWND) {
    let v = VIEW.get();
    match popup::track(v) {
        1 => unsafe {
            PostMessageW(h, OPEN, 0, 0);
        },
        2 => unsafe {
            PostMessageW(h, EXIT, 0, 0);
        },
        id @ (3 | 4) if !v.busy && !VIEW.get().busy => {
            let action = if id == 3 {
                Action::System(!v.system)
            } else {
                Action::Tun(!v.tun)
            };
            signal(Signal::Tray(action));
        }
        _ => {}
    }
}
unsafe extern "system" fn desktop_proc(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        match msg {
            WM_CLOSE if KEEP_DRAFT.get() => {
                ShowWindow(h, SW_HIDE);
                return 0;
            }
            OPEN => {
                show(h);
                return 0;
            }
            EXIT => {
                KEEP_DRAFT.set(false);
                ShowWindow(h, SW_SHOWNA);
                return DefSubclassProc(h, WM_CLOSE, 0, 0);
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(h, Some(desktop_proc), id);
            }
            _ => (),
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}
#[test]
fn close_keeps_a_draft_until_reopened_and_saved() {
    // Use a small offscreen window to exercise the real Windows close path.
    unsafe {
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("Draft test"),
            WS_POPUP,
            -32000,
            -32000,
            1,
            1,
            null_mut(),
            null_mut(),
            null_mut(),
            std::ptr::null(),
        );
        assert!(!h.is_null());
        assert_ne!(SetWindowSubclass(h, Some(desktop_proc), 1, 0), 0);
        ShowWindow(h, SW_SHOWNOACTIVATE);
        keep_draft(true);
        SendMessageW(h, WM_CLOSE, 0, 0);
        assert_ne!(IsWindow(h), 0);
        assert_eq!(IsWindowVisible(h), 0);
        ShowWindow(h, SW_SHOWNOACTIVATE);
        keep_draft(false);
        SendMessageW(h, WM_CLOSE, 0, 0);
        assert_eq!(IsWindow(h), 0);
    }
}

// SAFETY: installed and removed on the window's UI thread. No borrowed state
// crosses the callback boundary; restart is a registered Windows message id.
unsafe extern "system" fn proc(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    restart: usize,
) -> LRESULT {
    unsafe {
        match msg {
            OPEN => {
                signal(Signal::Open);
                return 0;
            }
            EXIT | WM_CLOSE => {
                signal(Signal::Exit);
                return 0;
            }
            CALLBACK => {
                match lp as u32 {
                    WM_LBUTTONUP | NIN_SELECT | NIN_KEYSELECT => signal(Signal::Open),
                    WM_RBUTTONUP | WM_CONTEXTMENU => menu(h),
                    _ => {}
                }
                return 0;
            }
            WM_NCDESTROY => {
                WINDOW.set(null_mut());
                RemovePropW(h, marker().as_ptr());
                RemoveWindowSubclass(h, Some(proc), id);
                icon(h, NIM_DELETE);
            }
            _ if msg as usize == restart && !icon(h, NIM_ADD) => {
                signal(Signal::NoIcon);
            }
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}
