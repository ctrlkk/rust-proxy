//! Use Windows' menu drawing, keyboard navigation and check marks.
use super::View;
use std::ptr::{null, null_mut};
use windows_sys::{
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Foundation::*,
        System::{LibraryLoader::*, SystemInformation::OSVERSIONINFOW},
        UI::WindowsAndMessaging::*,
    },
    w,
};

fn theme(dark: bool) {
    // Optional UxTheme exports. Ordinal 135 had a different ABI before
    // Windows 10 1903. Fall back to the OS default if unavailable.
    unsafe {
        let mut version: OSVERSIONINFOW = std::mem::zeroed();
        version.dwOSVersionInfoSize = std::mem::size_of_val(&version) as u32;
        if RtlGetVersion(&mut version) != 0
            || version.dwMajorVersion != 10
            || version.dwBuildNumber < 18362
        {
            return;
        }
        let dll = GetModuleHandleW(w!("uxtheme.dll"));
        if dll.is_null() {
            return;
        }
        if let (Some(mode), Some(flush)) = (
            GetProcAddress(dll, 135usize as _),
            GetProcAddress(dll, 136usize as _),
        ) {
            let mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(mode);
            let flush: unsafe extern "system" fn() = std::mem::transmute(flush);
            mode(if dark { 2 } else { 3 });
            flush();
        }
    }
}
pub(super) fn track(v: View) -> i32 {
    unsafe {
        theme(v.dark);
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        // A separate, unowned tool window takes focus, never the dashboard.
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("Rust Proxy Menu"),
            WS_POPUP,
            p.x,
            p.y,
            1,
            1,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        if h.is_null() {
            return 0;
        }
        let m = CreatePopupMenu();
        if m.is_null() {
            DestroyWindow(h);
            return 0;
        }
        AppendMenuW(m, MF_STRING, 1, w!("打开 Rust Proxy"));
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        for (id, name, on, active) in [
            (3, "系统代理", v.system, v.active_system),
            (4, "TUN 虚拟网卡", v.tun, v.active_tun),
        ] {
            let suffix = if on && !v.running {
                "（等待启动）"
            } else if on && !active {
                "（未生效）"
            } else {
                ""
            };
            let label: Vec<_> = format!("{name}{suffix}\0").encode_utf16().collect();
            let mut flags = MF_STRING;
            if on {
                flags |= MF_CHECKED;
            }
            if v.busy {
                flags |= MF_GRAYED;
            }
            AppendMenuW(m, flags, id, label.as_ptr());
        }
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        AppendMenuW(m, MF_STRING, 2, w!("退出"));
        SetForegroundWindow(h);
        let choice = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, h, null());
        DestroyMenu(m);
        DestroyWindow(h);
        choice
    }
}
