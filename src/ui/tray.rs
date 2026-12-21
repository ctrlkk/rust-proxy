//! The native window owns the tray icon. Keep processing shell callbacks even
//! while the renderer is suspended, without retaining a pointer to App.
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
const HIDE_INITIAL: u32 = WM_APP + 475;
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
    static SILENT: Cell<bool> = const { Cell::new(false) };
    static ENABLED: Cell<bool> = const { Cell::new(true) };
    static WINDOW: Cell<HWND> = const { Cell::new(null_mut()) };
    static VIEW: Cell<View> = Cell::default();
    static COMMANDS: std::cell::OnceCell<std::sync::mpsc::Sender<Action>> = const { std::cell::OnceCell::new() };
    static UPDATES: std::cell::OnceCell<std::sync::mpsc::Receiver<(View,bool)>> = const { std::cell::OnceCell::new() };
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
pub fn pending() -> bool {
    VIEW.get().busy
}
pub fn set_busy(busy: bool) {
    VIEW.set(View { busy, ..VIEW.get() });
}
pub fn sync(ctx: &eframe::egui::Context, s: &State, busy: bool) {
    update(View {
        dark: ctx.style().visuals.dark_mode,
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
pub fn set_enabled(value: bool) {
    ENABLED.set(value);
}

#[test]
fn tray_uses_effective_status_for_four_distinct_colors() {
    let ctx = eframe::egui::Context::default();
    let mut state = State::default();
    state.switches.system = true;
    state.switches.tun = true;
    sync(&ctx, &state, false);
    assert_eq!(VIEW.get().appearance(), View::default().appearance());
    let mut colors = std::collections::HashSet::new();
    state.running = true;
    for (system, tun) in [(false, false), (true, false), (false, true), (true, true)] {
        state.system = system;
        state.tun = tun;
        sync(&ctx, &state, false);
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
pub fn install(
    cc: &eframe::CreationContext<'_>,
    settings: &super::settings::Settings,
    commands: std::sync::mpsc::Sender<Action>,
    position: Option<[i32; 2]>,
) -> impl FnMut(&State, bool) + Send + use<> {
    set_enabled(!settings.exit_on_close);
    let h = attach(cc, position, settings.silent_start) as usize;
    let (tx, rx) = std::sync::mpsc::channel();
    COMMANDS.with(|c| {
        let _ = c.set(commands);
    });
    UPDATES.with(|c| {
        let _ = c.set(rx);
    });
    move |s, done| {
        if h != 0 && tx.send((snapshot(s), done)).is_ok() {
            unsafe {
                PostMessageW(h as HWND, UPDATE, 0, 0);
            }
        }
    }
}
pub fn silent() -> bool {
    SILENT.get()
}
fn attach(cc: &eframe::CreationContext<'_>, position: Option<[i32; 2]>, silent: bool) -> HWND {
    let Ok(handle) = cc.window_handle() else {
        return null_mut();
    };
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return null_mut();
    };
    let h = win.hwnd.get() as HWND;
    if let Some(pos) = position {
        restore_position(h, pos);
    }
    unsafe {
        let restart = RegisterWindowMessageW(w!("TaskbarCreated"));
        if restart != 0 && SetWindowSubclass(h, Some(proc), 1, restart as usize) != 0 {
            WINDOW.set(h);
            SetPropW(h, marker().as_ptr(), h);
            SILENT.set(icon(h, NIM_ADD) && silent);
            if self::silent() {
                cloak(h, true);
            }
            return h;
        }
    }
    null_mut()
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
// Keep the initial ShowWindow call out of the compositor until it can be hidden.
fn cloak(h: HWND, enabled: bool) {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
    let value = i32::from(enabled);
    unsafe {
        DwmSetWindowAttribute(h, DWMWA_CLOAK as u32, std::ptr::from_ref(&value).cast(), 4);
    }
}
fn show(h: HWND) {
    if SILENT.replace(false) {
        cloak(h, false);
    }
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
        id @ (3 | 4) if !v.busy && !pending() => {
            let action = if id == 3 {
                Action::System(!v.system)
            } else {
                Action::Tun(!v.tun)
            };
            set_busy(COMMANDS.with(|c| c.get().is_some_and(|tx| tx.send(action).is_ok())));
        }
        _ => {}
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
            // eframe calls ShowWindow after painting. Hide after the transition,
            // unless an explicit open already arrived from the tray.
            WM_SHOWWINDOW | WM_WINDOWPOSCHANGED if silent() && IsWindowVisible(h) != 0 => {
                PostMessageW(h, HIDE_INITIAL, 0, 0);
            }
            HIDE_INITIAL if silent() => {
                ShowWindow(h, SW_HIDE);
                return 0;
            }
            UPDATE => {
                UPDATES.with(|c| {
                    if let Some(rx) = c.get() {
                        while let Ok((v, done)) = rx.try_recv() {
                            let old = VIEW.get();
                            update(View {
                                dark: old.dark,
                                busy: !done && old.busy,
                                ..v
                            });
                        }
                    }
                });
                return 0;
            }
            WM_CLOSE if ENABLED.get() => {
                if icon(h, NIM_MODIFY) || icon(h, NIM_ADD) {
                    ShowWindow(h, SW_HIDE);
                } else {
                    show(h);
                    MessageBoxW(
                        h,
                        w!("无法创建托盘图标，请在设置中关闭「关闭到托盘」后退出。"),
                        w!("Rust Proxy"),
                        MB_OK,
                    );
                }
                return 0;
            }
            OPEN => {
                show(h);
                return 0;
            }
            EXIT => {
                if IsWindowVisible(h) == 0 {
                    cloak(h, true);
                }
                SILENT.set(false);
                ShowWindow(h, SW_SHOWNA);
                return DefSubclassProc(h, WM_CLOSE, 0, 0);
            }
            CALLBACK => {
                match lp as u32 {
                    WM_LBUTTONUP | NIN_SELECT | NIN_KEYSELECT => show(h),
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
            _ if msg as usize == restart && !icon(h, NIM_ADD) && IsWindowVisible(h) == 0 => {
                show(h);
            }
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}
