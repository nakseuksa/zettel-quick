use std::path::Path;
use std::process::Command;
#[cfg(windows)]
use std::sync::atomic::{AtomicIsize, Ordering};
use tauri::{PhysicalPosition, PhysicalSize, WebviewWindow};

#[cfg(windows)]
const RUN_REG_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const RUN_VALUE_NAME: &str = "ZettelQuick";

#[cfg(target_os = "linux")]
const AUTOSTART_DESKTOP_NAME: &str = "zettel-quick.desktop";

/// 记录呼出笔记窗之前的上一个外部前台窗口句柄，以便取消置顶退至后方时无缝归还键盘焦点
#[cfg(windows)]
static LAST_EXTERNAL_HWND: AtomicIsize = AtomicIsize::new(0);

/// 检测当前是否运行在 Linux Wayland 会话中
pub fn is_wayland_session() -> bool {
    #[cfg(target_os = "linux")]
    {
        let has_wayland_display = std::env::var("WAYLAND_DISPLAY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());
        let is_wayland_type = std::env::var("XDG_SESSION_TYPE")
            .ok()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("wayland"));
        has_wayland_display || is_wayland_type
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// 返回用于诊断日志的平台与桌面会话摘要（如 `linux/wayland/KDE`、`linux/x11`、`windows`）
pub fn session_summary() -> String {
    #[cfg(windows)]
    {
        "windows".to_string()
    }
    #[cfg(target_os = "macos")]
    {
        "macos".to_string()
    }
    #[cfg(target_os = "linux")]
    {
        let session = if is_wayland_session() {
            "wayland"
        } else if std::env::var("DISPLAY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
        {
            "x11"
        } else {
            "headless"
        };
        let desktop = std::env::var("XDG_CURRENT_DESKTOP")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        format!("linux/{session}/{desktop}")
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        std::env::consts::OS.to_string()
    }
}

/// 为无边框窗口启用 Windows 11 DWM 原生圆角与硬件阴影（Windows 10 下自动安全降级）
#[cfg(windows)]
pub fn apply_window_chrome(window: &WebviewWindow) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };

    if let Ok(hwnd) = window.hwnd() {
        let raw_hwnd = hwnd.0 as HWND;
        let corner_pref: u32 = DWMWCP_ROUND as u32;
        unsafe {
            let hr = DwmSetWindowAttribute(
                raw_hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                &corner_pref as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
            crate::log_debug!(
                "PLATFORM",
                "Applied Win11 DWM rounded corner attribute (HRESULT=0x{:08x})",
                hr as u32
            );
        }
    }
}

#[cfg(target_os = "linux")]
pub fn apply_window_chrome(window: &WebviewWindow) {
    use gtk::prelude::GtkWindowExt;

    if let Ok(gtk_win) = window.gtk_window() {
        gtk_win.set_skip_taskbar_hint(true);
        gtk_win.set_skip_pager_hint(true);
        crate::log_debug!(
            "PLATFORM",
            "Applied Linux GTK window chrome hints (skip_taskbar=true, skip_pager=true, wayland={})",
            is_wayland_session()
        );
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn apply_window_chrome(_window: &WebviewWindow) {}

/// 计算指定显示器工作区内的物理尺寸与水平居中、垂直偏上 22% 目标坐标
fn compute_centered_monitor_rect(
    area_x: i32,
    area_y: i32,
    area_w: i32,
    area_h: i32,
    scale: f64,
    logical_w: u32,
    logical_h: u32,
) -> (i32, i32, u32, u32) {
    let safe_scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let phys_w = ((logical_w as f64) * safe_scale).round().max(1.0) as u32;
    let phys_h = ((logical_h as f64) * safe_scale).round().max(1.0) as u32;
    let target_x = area_x + ((area_w - phys_w as i32) / 2).max(0);
    let target_y = area_y + (((area_h - phys_h as i32).max(0) as f64) * 0.22).round() as i32;
    (target_x, target_y, phys_w, phys_h)
}

/// 将窗口定位到当前鼠标指针所在显示器的水平居中、垂直偏上 22% 位置
pub fn position_on_cursor_monitor(window: &WebviewWindow, logical_w: u32, logical_h: u32) {
    // Wayland 协议禁止客户端读取全局鼠标坐标或设置绝对窗口位置；交由合成器在当前活动屏幕放置，仅确保逻辑尺寸准确
    if is_wayland_session() {
        if let Err(e) = window.set_size(tauri::LogicalSize::new(logical_w as f64, logical_h as f64))
        {
            crate::log_warn!(
                "WINDOW",
                "Wayland set_size({logical_w}x{logical_h}) failed: {e}"
            );
        }
        crate::log_debug!(
            "WINDOW",
            "Wayland session detected -> applied logical size {logical_w}x{logical_h} (compositor manages placement)"
        );
        return;
    }

    let cursor_opt = window.cursor_position().ok();
    let monitors = window.available_monitors().unwrap_or_default();

    let active_monitor = cursor_opt
        .and_then(|cursor| {
            monitors.iter().find(|m| {
                let pos = m.position();
                let size = m.size();
                cursor.x >= pos.x as f64
                    && cursor.x < (pos.x + size.width as i32) as f64
                    && cursor.y >= pos.y as f64
                    && cursor.y < (pos.y + size.height as i32) as f64
            })
        })
        .cloned()
        .or_else(|| window.primary_monitor().ok().flatten())
        .or_else(|| monitors.into_iter().next());

    let Some(monitor) = active_monitor else {
        crate::log_warn!("WINDOW", "Unable to detect any monitor when positioning window");
        return;
    };

    let scale = monitor.scale_factor();
    let work_area = monitor.work_area();
    let (target_x, target_y, phys_w, phys_h) = compute_centered_monitor_rect(
        work_area.position.x,
        work_area.position.y,
        work_area.size.width as i32,
        work_area.size.height as i32,
        scale,
        logical_w,
        logical_h,
    );

    // 混合 DPI 多屏顺序：先将窗口移入目标显示器使其完成 WM_DPICHANGED 切换，再施加目标物理尺寸并二次精确居中，避免先改尺寸再跨屏被二次缩放覆盖
    if let Err(e) = window.set_position(PhysicalPosition::new(target_x, target_y)) {
        crate::log_warn!("WINDOW", "initial set_position({target_x}, {target_y}) failed: {e}");
    }
    if let Err(e) = window.set_size(PhysicalSize::new(phys_w, phys_h)) {
        crate::log_warn!("WINDOW", "set_size({phys_w}x{phys_h}) failed: {e}");
    }
    if let Err(e) = window.set_position(PhysicalPosition::new(target_x, target_y)) {
        crate::log_warn!("WINDOW", "set_position({target_x}, {target_y}) failed: {e}");
    }
    crate::log_debug!(
        "WINDOW",
        "Positioned window on monitor {:?}: cursor={:?}, scale={scale:.2}, target=({target_x}, {target_y}), phys_size={phys_w}x{phys_h}",
        monitor.name(),
        cursor_opt
    );
}

/// 热重载尺寸配置且窗口当前可见时，按所在显示器缩放比同步窗口物理尺寸
pub fn resize_window_on_current_monitor(window: &WebviewWindow, logical_w: u32, logical_h: u32) {
    if is_wayland_session() {
        if let Err(e) = window.set_size(tauri::LogicalSize::new(logical_w as f64, logical_h as f64))
        {
            crate::log_warn!(
                "WINDOW",
                "Wayland resize set_size({logical_w}x{logical_h}) failed: {e}"
            );
        }
        return;
    }

    let scale = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| window.primary_monitor().ok().flatten())
        .map(|m| m.scale_factor())
        .unwrap_or(1.0);
    let safe_scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let phys_w = ((logical_w as f64) * safe_scale).round().max(1.0) as u32;
    let phys_h = ((logical_h as f64) * safe_scale).round().max(1.0) as u32;
    if let Err(e) = window.set_size(PhysicalSize::new(phys_w, phys_h)) {
        crate::log_warn!("WINDOW", "resize set_size({phys_w}x{phys_h}) failed: {e}");
    }
}

#[cfg(any(windows, test))]
fn is_ignored_shell_window_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
    )
}

#[cfg(windows)]
unsafe fn window_class_name(hwnd: windows_sys::Win32::Foundation::HWND) -> Option<String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW;
    let mut buf = [0u16; 256];
    let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if len > 0 {
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    } else {
        None
    }
}

/// 强制将窗口固定在所有普通窗口最外层（HWND_TOPMOST）并赋予内部 WebView2 键盘输入焦点
pub fn show_topmost_and_force_focus(window: &WebviewWindow) {
    show_and_force_focus(window, true);
}

/// 显示窗口并赋予内部 WebView2 键盘输入焦点；`topmost` 控制是否固定为 HWND_TOPMOST
pub fn show_and_force_focus(window: &WebviewWindow, topmost: bool) {
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_always_on_top(topmost);

    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindow,
            IsWindowVisible, SetForegroundWindow, SetWindowPos, ShowWindow, HWND_TOP, HWND_TOPMOST,
            SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_SHOW,
        };

        let target_hwnd = hwnd.0 as HWND;
        unsafe {
            let fg_hwnd = GetForegroundWindow();
            if !fg_hwnd.is_null()
                && fg_hwnd != target_hwnd
                && IsWindow(fg_hwnd) != 0
                && IsWindowVisible(fg_hwnd) != 0
                && IsIconic(fg_hwnd) == 0
            {
                let class_ok = window_class_name(fg_hwnd)
                    .map(|cls| !is_ignored_shell_window_class(&cls))
                    .unwrap_or(true);
                if class_ok {
                    LAST_EXTERNAL_HWND.store(fg_hwnd as isize, Ordering::Relaxed);
                }
            }

            let fg_thread = if !fg_hwnd.is_null() {
                GetWindowThreadProcessId(fg_hwnd, std::ptr::null_mut())
            } else {
                0
            };
            let mut target_thread = GetWindowThreadProcessId(target_hwnd, std::ptr::null_mut());
            if target_thread == 0 {
                target_thread = GetCurrentThreadId();
            }
            let attached = if fg_thread != 0 && fg_thread != target_thread {
                AttachThreadInput(fg_thread, target_thread, 1) != 0
            } else {
                false
            };

            ShowWindow(target_hwnd, SW_SHOW);
            let z_order_hwnd = if topmost { HWND_TOPMOST } else { HWND_TOP };
            let _ = SetWindowPos(
                target_hwnd,
                z_order_hwnd,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            let _ = BringWindowToTop(target_hwnd);
            let _ = SetForegroundWindow(target_hwnd);

            if attached {
                let _ = AttachThreadInput(fg_thread, target_thread, 0);
            }
        }
    }

    // 关键顺序：必须在外层 HWND 成为系统前台窗口之后，再调用 Tauri set_focus()
    // 将键盘焦点下发给内部 WebView2 控件，否则外层容器会吞掉首次按键（如 Esc）
    let _ = window.set_focus();
}

/// 仅修改窗口置顶层级（绝不附带 SWP_SHOWWINDOW，避免在后台静默启动时误把隐藏窗口画上屏幕）
pub fn promote_window_topmost(window: &WebviewWindow) {
    let _ = window.set_always_on_top(true);
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        };
        let target_hwnd = hwnd.0 as HWND;
        unsafe {
            let _ = SetWindowPos(
                target_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
    let _ = window.set_focus();
}

/// 取消窗口最外层置顶，立即将其压到其他窗口后面（HWND_BOTTOM），并将输入焦点归还给先前的外部窗口
pub fn send_window_to_back(window: &WebviewWindow) {
    let _ = window.set_always_on_top(false);

    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        use windows_sys::Win32::Foundation::{HWND, POINT};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetAncestor, GetCursorPos, IsIconic, IsWindow, IsWindowVisible, SetForegroundWindow,
            SetWindowPos, WindowFromPoint, GA_ROOT, HWND_BOTTOM, HWND_NOTOPMOST, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE,
        };

        let target_hwnd = hwnd.0 as HWND;
        unsafe {
            // 先解除 TOPMOST 扩展样式，再压入 Z 序底层
            let _ = SetWindowPos(
                target_hwnd,
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = SetWindowPos(
                target_hwnd,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );

            // 将键盘焦点交还给呼出前的外部活动窗口（若已关闭或最小化则尝试激活鼠标下方的顶层窗口）
            let prev_raw = LAST_EXTERNAL_HWND.load(Ordering::Relaxed);
            let mut restored_focus = false;
            if prev_raw != 0 {
                let prev_hwnd = prev_raw as HWND;
                if prev_hwnd != target_hwnd
                    && IsWindow(prev_hwnd) != 0
                    && IsWindowVisible(prev_hwnd) != 0
                    && IsIconic(prev_hwnd) == 0
                {
                    restored_focus = SetForegroundWindow(prev_hwnd) != 0;
                }
            }

            if !restored_focus {
                let mut pt = POINT { x: 0, y: 0 };
                if GetCursorPos(&mut pt) != 0 {
                    let under_cursor = WindowFromPoint(pt);
                    if !under_cursor.is_null() {
                        let root_hwnd = GetAncestor(under_cursor, GA_ROOT);
                        if !root_hwnd.is_null()
                            && root_hwnd != target_hwnd
                            && IsWindow(root_hwnd) != 0
                            && IsWindowVisible(root_hwnd) != 0
                            && IsIconic(root_hwnd) == 0
                        {
                            let class_ok = window_class_name(root_hwnd)
                                .map(|cls| !is_ignored_shell_window_class(&cls))
                                .unwrap_or(true);
                            if class_ok {
                                let _ = SetForegroundWindow(root_hwnd);
                            }
                        }
                    }
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if !is_wayland_session() {
            use gtk::prelude::WidgetExt;
            if let Ok(gtk_win) = window.gtk_window() {
                if let Some(gdk_win) = gtk_win.window() {
                    gdk_win.lower();
                }
            }
        }
    }
    crate::log_info!(
        "WINDOW",
        "Demoted capture window behind other windows (wayland={})",
        is_wayland_session()
    );
}

/// 将 config.toml 中的快捷键文本（如 `Ctrl+Alt+N`）转换为 XDG GlobalShortcuts 规范触发串（如 `CTRL+ALT+n`）
pub fn convert_hotkey_to_xdg_trigger(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut modifiers: Vec<&'static str> = Vec::new();
    let mut key_token: Option<String> = None;

    for part in trimmed.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        let lower = part.to_ascii_lowercase();
        let mod_name = match lower.as_str() {
            "ctrl" | "control" | "cmdorctrl" | "commandorcontrol" => Some("CTRL"),
            "alt" | "option" => Some("ALT"),
            "shift" => Some("SHIFT"),
            "super" | "meta" | "win" | "windows" | "cmd" | "command" | "logo" => Some("LOGO"),
            _ => None,
        };
        if let Some(m) = mod_name {
            if !modifiers.contains(&m) {
                modifiers.push(m);
            }
            continue;
        }

        let xkb_key = match lower.as_str() {
            "space" => "space".to_string(),
            "enter" | "return" => "Return".to_string(),
            "esc" | "escape" => "Escape".to_string(),
            "tab" => "Tab".to_string(),
            "backspace" => "BackSpace".to_string(),
            "delete" | "del" => "Delete".to_string(),
            "insert" | "ins" => "Insert".to_string(),
            "home" => "Home".to_string(),
            "end" => "End".to_string(),
            "pageup" | "pgup" => "Page_Up".to_string(),
            "pagedown" | "pgdn" => "Page_Down".to_string(),
            "up" | "arrowup" => "Up".to_string(),
            "down" | "arrowdown" => "Down".to_string(),
            "left" | "arrowleft" => "Left".to_string(),
            "right" | "arrowright" => "Right".to_string(),
            "`" | "backquote" | "grave" => "grave".to_string(),
            "-" | "minus" => "minus".to_string(),
            "=" | "equal" => "equal".to_string(),
            "[" | "bracketleft" => "bracketleft".to_string(),
            "]" | "bracketright" => "bracketright".to_string(),
            "\\" | "backslash" => "backslash".to_string(),
            ";" | "semicolon" => "semicolon".to_string(),
            "'" | "quote" | "apostrophe" => "apostrophe".to_string(),
            "," | "comma" => "comma".to_string(),
            "." | "period" => "period".to_string(),
            "/" | "slash" => "slash".to_string(),
            s if s.starts_with('f') && s[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) => {
                format!("F{}", &s[1..])
            }
            s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => s.to_string(),
            _ => part.to_string(),
        };
        key_token = Some(xkb_key);
    }

    let key = key_token?;
    if modifiers.is_empty() {
        Some(key)
    } else {
        Some(format!("{}+{key}", modifiers.join("+")))
    }
}

/// 在 Linux Wayland 会话中通过 XDG Desktop Portal (`org.freedesktop.portal.GlobalShortcuts`)
/// 注册全局快捷键并持续监听激活事件（支持 KDE Plasma 6 / Hyprland / GNOME 48+）
#[cfg(target_os = "linux")]
pub fn start_wayland_global_shortcut_portal(
    app: tauri::AppHandle,
    state: std::sync::Arc<crate::AppState>,
    preferred_hotkey: String,
) {
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
    use futures_util::StreamExt;

    tauri::async_runtime::spawn(async move {
        let proxy = match GlobalShortcuts::new().await {
            Ok(p) => p,
            Err(e) => {
                crate::log_warn!(
                    "HOTKEY",
                    "Wayland XDG GlobalShortcuts portal unavailable ({e}); bind your desktop shortcut to `zettel-quick --toggle`"
                );
                return;
            }
        };

        let session = match proxy.create_session().await {
            Ok(s) => s,
            Err(e) => {
                crate::log_warn!(
                    "HOTKEY",
                    "Failed creating Wayland GlobalShortcuts session ({e}); bind your desktop shortcut to `zettel-quick --toggle`"
                );
                return;
            }
        };

        let already_bound = match proxy.list_shortcuts(&session).await {
            Ok(req) => match req.response() {
                Ok(resp) => resp.shortcuts().iter().any(|s| s.id() == "toggle"),
                Err(_) => false,
            },
            Err(_) => false,
        };

        if !already_bound {
            let xdg_trigger = convert_hotkey_to_xdg_trigger(&preferred_hotkey);
            let mut new_shortcut =
                NewShortcut::new("toggle", "呼出 / 隐藏 ZettelQuick 卡片窗");
            if let Some(ref trigger) = xdg_trigger {
                new_shortcut = new_shortcut.preferred_trigger(Some(trigger.as_str()));
            }
            match proxy.bind_shortcuts(&session, &[new_shortcut], None).await {
                Ok(req) => match req.response() {
                    Ok(resp) => {
                        let summary: Vec<String> = resp
                            .shortcuts()
                            .iter()
                            .map(|s| format!("{}={}", s.id(), s.trigger_description()))
                            .collect();
                        crate::log_info!(
                            "HOTKEY",
                            "Bound Wayland XDG GlobalShortcuts portal (preferred='{}', xdg={:?}, bound={:?})",
                            preferred_hotkey,
                            xdg_trigger,
                            summary
                        );
                    }
                    Err(e) => {
                        crate::log_warn!(
                            "HOTKEY",
                            "Wayland GlobalShortcuts bind response rejected/cancelled ({e}); you can still bind `zettel-quick --toggle` in system settings"
                        );
                    }
                },
                Err(e) => {
                    crate::log_warn!(
                        "HOTKEY",
                        "Wayland GlobalShortcuts bind_shortcuts call failed ({e}); you can still bind `zettel-quick --toggle` in system settings"
                    );
                }
            }
        } else {
            crate::log_info!(
                "HOTKEY",
                "Reusing existing Wayland XDG GlobalShortcuts binding for 'toggle'"
            );
        }

        let mut activated_stream = match proxy.receive_activated().await {
            Ok(s) => s,
            Err(e) => {
                crate::log_error!(
                    "HOTKEY",
                    "Failed subscribing to Wayland GlobalShortcuts Activated signal: {e}"
                );
                return;
            }
        };

        // 保持 session 存活直至进程退出，持续接收全局快捷键激活事件
        let _keep_session_alive = session;
        while let Some(activated) = activated_stream.next().await {
            if activated.shortcut_id() == "toggle" {
                crate::log_debug!(
                    "HOTKEY",
                    "Wayland GlobalShortcuts portal activated 'toggle'"
                );
                crate::toggle_capture_window(&app, &state);
            }
        }
        crate::log_warn!("HOTKEY", "Wayland GlobalShortcuts portal stream ended");
    });
}

#[cfg(windows)]
fn build_autostart_command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\" --autostart", exe.to_string_lossy()))
}

#[cfg(target_os = "linux")]
fn linux_autostart_desktop_path() -> Option<std::path::PathBuf> {
    crate::config::xdg_config_home().map(|dir| dir.join("autostart").join(AUTOSTART_DESKTOP_NAME))
}

#[cfg(any(target_os = "linux", test))]
fn escape_desktop_exec_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for ch in arg.chars() {
        match ch {
            '"' | '\\' | '$' | '`' => {
                out.push('\\');
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[cfg(any(target_os = "linux", test))]
fn render_linux_autostart_desktop(exe: &Path) -> String {
    let escaped_exe = escape_desktop_exec_arg(&exe.to_string_lossy());
    format!(
        "[Desktop Entry]\n\
Type=Application\n\
Version=1.0\n\
Name=ZettelQuick\n\
Comment=Zero-friction Zettelkasten quick capture tool\n\
Exec={escaped_exe} --autostart\n\
Icon=com.zettelquick.capture\n\
Terminal=false\n\
StartupNotify=false\n\
Categories=Utility;Office;\n\
X-GNOME-Autostart-enabled=true\n\
X-KDE-autostart-after=panel\n"
    )
}

#[cfg(any(target_os = "linux", test))]
fn is_autostart_desktop_active(content: &str) -> bool {
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if key == "Hidden" && val.eq_ignore_ascii_case("true") {
                return false;
            }
            if key == "X-GNOME-Autostart-enabled" && val.eq_ignore_ascii_case("false") {
                return false;
            }
        }
    }
    true
}

#[cfg(any(target_os = "linux", test))]
fn extract_desktop_exec_binary(content: &str) -> Option<String> {
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("Exec=") {
            let trimmed = rest.trim();
            if let Some(after_quote) = trimmed.strip_prefix('"') {
                let mut out = String::new();
                let mut chars = after_quote.chars().peekable();
                while let Some(ch) = chars.next() {
                    if ch == '\\' {
                        if let Some(next) = chars.next() {
                            out.push(next);
                        }
                    } else if ch == '%' && chars.peek() == Some(&'%') {
                        chars.next();
                        out.push('%');
                    } else if ch == '"' {
                        return Some(out);
                    } else {
                        out.push(ch);
                    }
                }
                return Some(out);
            }
            return trimmed
                .split_whitespace()
                .next()
                .map(|s| s.replace("%%", "%"));
        }
    }
    None
}

#[cfg(windows)]
pub fn is_autostart_enabled() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(run_key) = hkcu.open_subkey(RUN_REG_KEY) else {
        return false;
    };
    run_key.get_value::<String, _>(RUN_VALUE_NAME).is_ok()
}

#[cfg(target_os = "linux")]
pub fn is_autostart_enabled() -> bool {
    let Some(path) = linux_autostart_desktop_path() else {
        return false;
    };
    let Ok(content) = std::fs::read_to_string(&path) else {
        return false;
    };
    is_autostart_desktop_active(&content)
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn is_autostart_enabled() -> bool {
    false
}

#[cfg(windows)]
pub fn set_autostart_enabled(enabled: bool) -> Result<bool, String> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (run_key, _) = hkcu
        .create_subkey(RUN_REG_KEY)
        .map_err(|e| format!("打开注册表启动项失败: {e}"))?;

    if enabled {
        let cmd = build_autostart_command().ok_or_else(|| "无法获取当前可执行文件路径".to_string())?;
        run_key
            .set_value(RUN_VALUE_NAME, &cmd)
            .map_err(|e| {
                crate::log_error!("PLATFORM", "Failed writing HKCU Run autostart registry: {e}");
                format!("写入开机自启注册表失败: {e}")
            })?;
        crate::log_info!("PLATFORM", "Autostart enabled in HKCU Run -> {cmd}");
        Ok(true)
    } else {
        let _ = run_key.delete_value(RUN_VALUE_NAME);
        crate::log_info!("PLATFORM", "Autostart disabled (removed from HKCU Run)");
        Ok(false)
    }
}

#[cfg(target_os = "linux")]
pub fn set_autostart_enabled(enabled: bool) -> Result<bool, String> {
    let path = linux_autostart_desktop_path()
        .ok_or_else(|| "无法定位 XDG autostart 配置目录".to_string())?;

    if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| format!("无法获取当前可执行文件路径: {e}"))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建 autostart 目录失败: {e}"))?;
        }
        let desktop_text = render_linux_autostart_desktop(&exe);
        std::fs::write(&path, desktop_text).map_err(|e| {
            crate::log_error!(
                "PLATFORM",
                "Failed writing Linux autostart entry '{}': {e}",
                path.display()
            );
            format!("写入开机自启配置失败: {e}")
        })?;
        crate::log_info!(
            "PLATFORM",
            "Autostart enabled via XDG desktop entry -> '{}' (exe='{}')",
            path.display(),
            exe.display()
        );
        Ok(true)
    } else {
        if path.exists() {
            if let Err(e) = std::fs::remove_file(&path) {
                crate::log_error!(
                    "PLATFORM",
                    "Failed removing Linux autostart entry '{}': {e}",
                    path.display()
                );
                return Err(format!("移除开机自启配置失败: {e}"));
            }
        }
        crate::log_info!(
            "PLATFORM",
            "Autostart disabled (removed '{}')",
            path.display()
        );
        Ok(false)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn set_autostart_enabled(_enabled: bool) -> Result<bool, String> {
    Ok(false)
}

/// 若用户此前已开启开机自启，并将原便携 .exe 移动/重命名到了新目录（原路径已不存在），启动时自动修复注册表路径
#[cfg(windows)]
pub fn heal_autostart_path_if_enabled() {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(run_key) = hkcu.open_subkey(RUN_REG_KEY) else {
        return;
    };
    let Ok(raw_cmd) = run_key.get_value::<String, _>(RUN_VALUE_NAME) else {
        return;
    };

    // 提取已注册命令中的可执行文件路径：仅当旧路径已不存在时才自动迁移更新，避免临时或开发目录副本覆盖正式安装路径
    let extracted_exe = if let Some(rest) = raw_cmd.trim().strip_prefix('"') {
        rest.split_once('"').map(|(exe, _)| exe)
    } else {
        raw_cmd.trim().split_whitespace().next()
    };

    if let Some(old_exe) = extracted_exe {
        if !Path::new(old_exe).exists() {
            let _ = set_autostart_enabled(true);
        }
    }
}

#[cfg(target_os = "linux")]
pub fn heal_autostart_path_if_enabled() {
    let Some(path) = linux_autostart_desktop_path() else {
        return;
    };
    let Ok(content) = std::fs::read_to_string(&path) else {
        return;
    };
    if !is_autostart_desktop_active(&content) {
        return;
    }
    if let Some(old_exe) = extract_desktop_exec_binary(&content) {
        if !Path::new(&old_exe).exists() {
            crate::log_info!(
                "PLATFORM",
                "Healing stale Linux autostart binary path '{old_exe}' -> current exe"
            );
            let _ = set_autostart_enabled(true);
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn heal_autostart_path_if_enabled() {}

#[cfg(windows)]
fn to_wide_null(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// 使用系统文件管理器或默认关联程序打开指定目录或文件
pub fn open_in_os(path: &Path) {
    crate::log_info!("PLATFORM", "Opening path in OS shell: '{}'", path.display());
    #[cfg(windows)]
    {
        if path.is_dir() {
            if let Err(e) = Command::new("explorer").arg(path).spawn() {
                crate::log_error!(
                    "PLATFORM",
                    "Failed opening directory '{}' in explorer: {e}",
                    path.display()
                );
            }
        } else {
            use windows_sys::Win32::UI::Shell::ShellExecuteW;
            use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

            let wide_op = to_wide_null(std::ffi::OsStr::new("open"));
            let wide_path = to_wide_null(path.as_os_str());
            let result = unsafe {
                ShellExecuteW(
                    std::ptr::null_mut(),
                    wide_op.as_ptr(),
                    wide_path.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    SW_SHOWNORMAL,
                )
            };
            if (result as isize) <= 32 {
                crate::log_error!(
                    "PLATFORM",
                    "ShellExecuteW failed for '{}' (code={})",
                    path.display(),
                    result as isize
                );
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::process::Stdio;
        if let Err(e) = Command::new("xdg-open")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            crate::log_error!(
                "PLATFORM",
                "Failed opening '{}' via xdg-open: {e}",
                path.display()
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        use std::process::Stdio;
        if let Err(e) = Command::new("open")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            crate::log_error!(
                "PLATFORM",
                "Failed opening '{}' via open: {e}",
                path.display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_centered_monitor_rect_handles_mixed_dpi_and_negative_origin() {
        // 1.0x 主屏 (0, 0, 1920x1040)
        let (x1, y1, w1, h1) = compute_centered_monitor_rect(0, 0, 1920, 1040, 1.0, 640, 360);
        assert_eq!((w1, h1), (640, 360));
        assert_eq!(x1, 640);
        assert_eq!(y1, 150); // ((1040 - 360) * 0.22).round() = 150

        // 1.5x 副屏位于左侧负坐标 (-2560, 0, 2560x1400)
        let (x2, y2, w2, h2) = compute_centered_monitor_rect(-2560, 0, 2560, 1400, 1.5, 640, 360);
        assert_eq!((w2, h2), (960, 540));
        assert_eq!(x2, -2560 + (2560 - 960) / 2);
        assert_eq!(y2, (((1400 - 540) as f64) * 0.22).round() as i32);
    }

    #[test]
    fn ignored_shell_window_classes_filter_taskbar_and_tray() {
        assert!(is_ignored_shell_window_class("Shell_TrayWnd"));
        assert!(is_ignored_shell_window_class("Shell_SecondaryTrayWnd"));
        assert!(is_ignored_shell_window_class("NotifyIconOverflowWindow"));
        assert!(is_ignored_shell_window_class(
            "TopLevelWindowForOverflowXamlIsland"
        ));
        assert!(!is_ignored_shell_window_class("Notepad"));
        assert!(!is_ignored_shell_window_class("Chrome_WidgetWin_1"));
    }

    #[cfg(windows)]
    #[test]
    fn to_wide_null_preserves_metacharacters_without_shell_quoting() {
        let path = Path::new(r"D:\Notes&Tools\%APPDATA%\卡片 config.toml");
        let wide = to_wide_null(path.as_os_str());
        assert_eq!(wide.last().copied(), Some(0));
        let decoded = String::from_utf16_lossy(&wide[..wide.len() - 1]);
        assert_eq!(decoded, r"D:\Notes&Tools\%APPDATA%\卡片 config.toml");
    }

    #[test]
    fn convert_hotkey_to_xdg_trigger_maps_common_shortcuts() {
        assert_eq!(
            convert_hotkey_to_xdg_trigger("Ctrl+Alt+N").as_deref(),
            Some("CTRL+ALT+n")
        );
        assert_eq!(
            convert_hotkey_to_xdg_trigger("Super+Shift+Space").as_deref(),
            Some("LOGO+SHIFT+space")
        );
        assert_eq!(
            convert_hotkey_to_xdg_trigger("CommandOrControl+F12").as_deref(),
            Some("CTRL+F12")
        );
        assert_eq!(
            convert_hotkey_to_xdg_trigger("Alt+Enter").as_deref(),
            Some("ALT+Return")
        );
        assert_eq!(convert_hotkey_to_xdg_trigger("   "), None);
    }

    #[test]
    fn linux_autostart_desktop_roundtrips_special_paths() {
        let exe = Path::new("/home/alice/My Apps/zettel$100%/zettel-quick");
        let desktop = render_linux_autostart_desktop(exe);
        assert!(is_autostart_desktop_active(&desktop));
        assert_eq!(
            extract_desktop_exec_binary(&desktop).as_deref(),
            Some("/home/alice/My Apps/zettel$100%/zettel-quick")
        );
        assert!(desktop.contains("X-KDE-autostart-after=panel"));

        assert!(!is_autostart_desktop_active(
            "[Desktop Entry]\nHidden=true\nExec=/usr/bin/zettel-quick\n"
        ));
        assert!(!is_autostart_desktop_active(
            "[Desktop Entry]\nX-GNOME-Autostart-enabled=false\n"
        ));
    }
}
