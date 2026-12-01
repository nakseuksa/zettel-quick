#[macro_use]
pub mod logger;
pub mod config;
pub mod draft;
pub mod indexer;
pub mod platform;
pub mod writer;

use config::{config_file_path, draft_cache_path, load_or_init_config, parse_config_str, AppConfig};
use draft::DraftSession;
use indexer::{CardSuggestion, TagSuggestion, VaultIndexer};
use notify::{Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use parking_lot::{Mutex, RwLock};
use serde::Serialize;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WebviewWindow, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use writer::{archive_session, paste_clipboard_image_to_vault, ArchiveOutcome};

pub struct AppState {
    pub config: RwLock<AppConfig>,
    pub draft: Mutex<DraftSession>,
    pub indexer: VaultIndexer,
    pub pinned: AtomicBool,
    pub draft_epoch: AtomicU64,
    pub config_watcher: Mutex<Option<RecommendedWatcher>>,
    pub tray_hotkey_updater: Mutex<Option<Box<dyn Fn(&str) + Send + Sync>>>,
}

impl AppState {
    pub fn new(initial_cfg: AppConfig, draft: DraftSession, indexer: VaultIndexer) -> Self {
        let initial_pinned = initial_cfg.ui.always_on_top_default;
        Self {
            config: RwLock::new(initial_cfg),
            draft: Mutex::new(draft),
            indexer,
            pinned: AtomicBool::new(initial_pinned),
            draft_epoch: AtomicU64::new(0),
            config_watcher: Mutex::new(None),
            tray_hotkey_updater: Mutex::new(None),
        }
    }

    /// 同步前端草稿；若携带旧 `epoch` 则丢弃过期同步以防止覆盖已完成归档/丢弃/唤回后的新会话
    pub fn sync_draft_with_epoch(
        &self,
        content: String,
        target_index: usize,
        epoch: Option<u64>,
    ) -> bool {
        let mut draft = self.draft.lock();
        let current_epoch = self.draft_epoch.load(Ordering::Acquire);
        if let Some(req_epoch) = epoch {
            if req_epoch != current_epoch {
                log_debug!(
                    "DRAFT",
                    "Dropped stale sync_draft (req_epoch={req_epoch}, current_epoch={current_epoch})"
                );
                return false;
            }
        }
        draft.update_content(content, target_index);
        true
    }

    /// 单锁执行归档（消除读取 prev_recalled_path 与写入之间的 TOCTOU），释放锁后再同步更新索引
    pub fn archive_card_inner(
        &self,
        content: String,
        target_index: usize,
    ) -> Result<(ArchiveOutcome, bool, u64), String> {
        let cfg = self.config.read().clone();
        let (prev_recalled_path, outcome, has_last_archived, next_epoch) = {
            let mut draft = self.draft.lock();
            let prev_recalled = draft.active_recall.as_ref().map(|r| r.file_path.clone());
            let res = archive_session(&cfg, &mut draft, content, target_index)?;
            let epoch = self.draft_epoch.fetch_add(1, Ordering::AcqRel) + 1;
            (prev_recalled, res, draft.last_archived.is_some(), epoch)
        };

        // 同步增量索引，确保新落盘或改名的卡片 0ms 可在下一张卡 [[ 补全中检索到
        match &outcome {
            ArchiveOutcome::Saved { file_path, .. } => {
                let new_p = Path::new(file_path);
                if let Some(old_p) = prev_recalled_path {
                    if old_p != new_p {
                        self.indexer.remove_single_file(&old_p);
                    }
                }
                self.indexer.upsert_single_file(new_p);
            }
            ArchiveOutcome::DeletedRecalled { deleted_path } => {
                self.indexer.remove_single_file(Path::new(deleted_path));
            }
            ArchiveOutcome::EmptySkipped => {}
        }

        Ok((outcome, has_last_archived, next_epoch))
    }

    pub fn discard_draft_inner(&self) -> (bool, u64) {
        let mut draft = self.draft.lock();
        draft.discard_current_draft();
        let next_epoch = self.draft_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        (draft.last_archived.is_some(), next_epoch)
    }

    pub fn recall_last_card_inner(&self) -> Result<(draft::LastArchivedCard, u64), String> {
        let mut draft = self.draft.lock();
        let recalled = draft.begin_recall_last()?;
        let next_epoch = self.draft_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        Ok((recalled, next_epoch))
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrontendBootState {
    pub config: AppConfig,
    pub draft_content: String,
    pub target_index: usize,
    pub is_recalling_last: bool,
    pub has_last_archived: bool,
    pub pinned: bool,
    pub draft_epoch: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowActivatedPayload {
    pub has_last_archived: bool,
    pub is_recalling_last: bool,
    pub pinned: bool,
    pub draft_epoch: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveResponse {
    pub outcome: ArchiveOutcome,
    pub has_last_archived: bool,
    pub draft_epoch: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscardResponse {
    pub has_last_archived: bool,
    pub draft_epoch: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecallResponse {
    pub content: String,
    pub target_index: usize,
    pub filename: String,
    pub draft_epoch: u64,
}

#[tauri::command]
fn get_initial_state(state: State<'_, Arc<AppState>>) -> FrontendBootState {
    let cfg = state.config.read().clone();
    let draft = state.draft.lock();
    let draft_epoch = state.draft_epoch.load(Ordering::Acquire);
    FrontendBootState {
        config: cfg,
        draft_content: draft.content.clone(),
        target_index: draft.target_index,
        is_recalling_last: draft.active_recall.is_some(),
        has_last_archived: draft.last_archived.is_some(),
        pinned: state.pinned.load(Ordering::Relaxed),
        draft_epoch,
    }
}

#[tauri::command]
fn sync_draft(
    state: State<'_, Arc<AppState>>,
    content: String,
    target_index: usize,
    epoch: Option<u64>,
) -> bool {
    state.sync_draft_with_epoch(content, target_index, epoch)
}

#[tauri::command]
fn archive_card(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    content: String,
    target_index: usize,
    hide_after: bool,
) -> Result<ArchiveResponse, String> {
    let (outcome, has_last_archived, draft_epoch) =
        state.archive_card_inner(content, target_index)?;

    if hide_after {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.hide();
        }
    }

    Ok(ArchiveResponse {
        outcome,
        has_last_archived,
        draft_epoch,
    })
}

#[tauri::command]
fn discard_draft(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    hide_after: bool,
) -> Result<DiscardResponse, String> {
    let (has_last_archived, draft_epoch) = state.discard_draft_inner();

    if hide_after {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.hide();
        }
    }

    Ok(DiscardResponse {
        has_last_archived,
        draft_epoch,
    })
}

#[tauri::command]
fn recall_last_card(state: State<'_, Arc<AppState>>) -> Result<RecallResponse, String> {
    let (recalled, draft_epoch) = state.recall_last_card_inner()?;
    let filename = recalled
        .file_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    Ok(RecallResponse {
        content: recalled.raw_body,
        target_index: recalled.target_index,
        filename,
        draft_epoch,
    })
}

#[tauri::command]
fn paste_clipboard_image(state: State<'_, Arc<AppState>>) -> Result<Option<String>, String> {
    let cfg = state.config.read().clone();
    let mut draft = state.draft.lock();
    paste_clipboard_image_to_vault(&cfg, &mut draft)
}

#[tauri::command]
fn search_cards(state: State<'_, Arc<AppState>>, query: String, limit: usize) -> Vec<CardSuggestion> {
    state.indexer.search_cards(&query, limit)
}

#[tauri::command]
fn search_tags(state: State<'_, Arc<AppState>>, query: String, limit: usize) -> Vec<TagSuggestion> {
    state.indexer.search_tags(&query, limit)
}

#[tauri::command]
fn toggle_pin(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<bool, String> {
    let next = !state.pinned.load(Ordering::Relaxed);
    state.pinned.store(next, Ordering::Relaxed);
    if let Some(win) = app.get_webview_window("main") {
        if next {
            platform::promote_window_topmost(&win);
            log_info!("WINDOW", "Ctrl+Shift+P / Pin toggled -> promoted to TOPMOST (pinned=true)");
        } else {
            platform::send_window_to_back(&win);
            log_info!(
                "WINDOW",
                "Ctrl+Shift+P / Pin toggled -> demoted behind other windows (pinned=false)"
            );
        }
    }
    Ok(next)
}

#[tauri::command]
fn hide_capture_window(app: AppHandle) {
    log_debug!("WINDOW", "Frontend requested hide_capture_window");
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
}

#[tauri::command]
fn log_frontend_event(level: String, scope: String, message: String) {
    let lvl = logger::LogLevel::from_str_lossy(&level);
    let target = if scope.trim().is_empty() {
        "FRONTEND"
    } else {
        scope.trim()
    };
    logger::write_log(lvl, target, &message);
}

/// 前端 DOM 与键盘事件挂载完毕后回调：若当前窗口已处于显示态（如首次引导后立即弹出），补发一次内部焦点绑定
#[tauri::command]
fn notify_frontend_ready(app: AppHandle, state: State<'_, Arc<AppState>>) {
    if let Some(win) = app.get_webview_window("main") {
        if win.is_visible().unwrap_or(false) {
            let topmost = state.pinned.load(Ordering::Relaxed);
            log_debug!(
                "WINDOW",
                "Frontend ready while window is visible -> reinforcing WebView2 focus (topmost={topmost})"
            );
            platform::show_and_force_focus(&win, topmost);
        }
    }
}

/// 唤起编辑弹窗：若原本处于隐藏态则定位到当前鼠标所在屏幕并遵循 `always_on_top_default`；若已显示则恢复最外层置顶并聚焦
pub fn summon_window(app: &AppHandle, state: &Arc<AppState>) {
    let Some(win) = app.get_webview_window("main") else {
        log_error!("WINDOW", "summon_window failed: WebviewWindow 'main' not found");
        return;
    };

    let is_visible = win.is_visible().unwrap_or(false);
    let should_pin = if !is_visible {
        let cfg = state.config.read();
        platform::position_on_cursor_monitor(&win, cfg.ui.width, cfg.ui.height);
        cfg.ui.always_on_top_default
    } else {
        // 窗口已存在但可能被 Ctrl+Shift+P 取消置顶退至后方，再次唤起时恢复置顶
        true
    };
    state.pinned.store(should_pin, Ordering::Relaxed);

    platform::show_and_force_focus(&win, should_pin);

    let payload = {
        let draft = state.draft.lock();
        WindowActivatedPayload {
            has_last_archived: draft.last_archived.is_some(),
            is_recalling_last: draft.active_recall.is_some(),
            pinned: should_pin,
            draft_epoch: state.draft_epoch.load(Ordering::Acquire),
        }
    };
    log_info!(
        "WINDOW",
        "Summoned capture window (was_visible={is_visible}, pinned={should_pin}, recalling={})",
        payload.is_recalling_last
    );
    let _ = app.emit("app:window-activated", payload);
}

/// 全局热键处理：若当前可见、已拥有输入焦点（且处于置顶状态或配置默认非置顶） -> 隐藏暂存草稿；否则 -> 唤起并聚焦
pub fn toggle_capture_window(app: &AppHandle, state: &Arc<AppState>) {
    let Some(win) = app.get_webview_window("main") else {
        log_error!("WINDOW", "toggle_capture_window: WebviewWindow 'main' missing");
        return;
    };
    let visible = win.is_visible().unwrap_or(false);
    let focused = win.is_focused().unwrap_or(false);
    let is_pinned = state.pinned.load(Ordering::Relaxed);
    let always_on_top_default = state.config.read().ui.always_on_top_default;

    if visible && focused && (is_pinned || !always_on_top_default) {
        let draft_chars = state.draft.lock().content.chars().count();
        log_info!(
            "WINDOW",
            "Toggle -> hiding active capture window (preserving draft chars={draft_chars})"
        );
        let _ = win.hide();
    } else {
        log_info!(
            "WINDOW",
            "Toggle -> summoning window (prev visible={visible}, pinned={is_pinned}, focused={focused})"
        );
        summon_window(app, state);
    }
}

fn format_tray_toggle_label(hotkey: &str) -> String {
    format!("呼出 / 隐藏卡片窗 ({hotkey})")
}

fn format_tray_tooltip(hotkey: &str) -> String {
    format!("ZettelQuick · 按 {hotkey} 速记卡片")
}

fn update_tray_hotkey_display(app: &AppHandle, state: &AppState, hotkey: &str) {
    if let Some(tray) = app.tray_by_id("zettel-tray") {
        let _ = tray.set_tooltip(Some(&format_tray_tooltip(hotkey)));
    }
    if let Some(updater) = state.tray_hotkey_updater.lock().as_ref() {
        updater(hotkey);
    }
}

fn register_hotkey_from_config(
    app: &AppHandle,
    new_shortcut: &str,
    fallback_shortcut: Option<&str>,
) -> Result<(), String> {
    let trimmed = new_shortcut.trim();
    if trimmed.is_empty() {
        log_warn!("HOTKEY", "Global shortcut string is empty -> skipping registration");
        return Err("快捷键配置为空".to_string());
    }

    if platform::is_wayland_session() {
        log_info!(
            "HOTKEY",
            "Wayland session uses XDG GlobalShortcuts portal / system shortcuts (`zettel-quick --toggle`); skipping X11 global_shortcut registration for '{trimmed}'"
        );
        return Ok(());
    }

    let parsed: Shortcut = trimmed.parse().map_err(|e| {
        let msg = format!("无法解析快捷键 '{trimmed}': {e:?}");
        log_error!("HOTKEY", "{msg}");
        msg
    })?;

    // 仅在确认新快捷键语法有效后再注销旧热键，解析失败时保持原热键不动
    let _ = app.global_shortcut().unregister_all();
    match app.global_shortcut().register(parsed) {
        Ok(_) => {
            log_info!("HOTKEY", "Registered global shortcut '{trimmed}'");
            Ok(())
        }
        Err(e) => {
            let msg = format!("注册全局快捷键 '{trimmed}' 失败（可能被其他软件占用）: {e}");
            log_error!("HOTKEY", "{msg}");
            if let Some(fb) = fallback_shortcut
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != trimmed)
            {
                if let Ok(fb_parsed) = fb.parse::<Shortcut>() {
                    match app.global_shortcut().register(fb_parsed) {
                        Ok(_) => {
                            log_info!("HOTKEY", "Rolled back global shortcut to previous '{fb}'");
                        }
                        Err(fb_err) => {
                            log_error!(
                                "HOTKEY",
                                "Failed rolling back global shortcut '{fb}': {fb_err}"
                            );
                        }
                    }
                }
            }
            Err(msg)
        }
    }
}

fn setup_tray(app: &AppHandle, state: Arc<AppState>) -> tauri::Result<()> {
    let hk = state.config.read().hotkey.toggle.clone();
    let toggle_label = format_tray_toggle_label(&hk);

    let item_toggle = MenuItem::with_id(app, "toggle", &toggle_label, true, None::<&str>)?;
    let toggle_ref = item_toggle.clone();
    *state.tray_hotkey_updater.lock() = Some(Box::new(move |new_hk: &str| {
        let _ = toggle_ref.set_text(format_tray_toggle_label(new_hk));
    }));
    let sep1 = PredefinedMenuItem::separator(app)?;
    let item_open_vault = MenuItem::with_id(app, "open_vault", "打开卡片盒目录", true, None::<&str>)?;
    let item_edit_cfg =
        MenuItem::with_id(app, "edit_config", "编辑配置文件 (config.toml)", true, None::<&str>)?;
    let item_open_log =
        MenuItem::with_id(app, "open_log", "查看运行日志 (zettel-quick.log)", true, None::<&str>)?;
    let item_reindex = MenuItem::with_id(app, "reindex", "重新扫描全库索引", true, None::<&str>)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let item_autostart = CheckMenuItem::with_id(
        app,
        "autostart",
        "开机自动启动",
        true,
        platform::is_autostart_enabled(),
        None::<&str>,
    )?;
    let sep3 = PredefinedMenuItem::separator(app)?;
    let item_quit = MenuItem::with_id(app, "quit", "退出 ZettelQuick", true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &item_toggle,
            &sep1,
            &item_open_vault,
            &item_edit_cfg,
            &item_open_log,
            &item_reindex,
            &sep2,
            &item_autostart,
            &sep3,
            &item_quit,
        ],
    )?;

    let autostart_ref = item_autostart.clone();
    let state_menu = Arc::clone(&state);
    let state_click = Arc::clone(&state);

    let mut tray_builder = TrayIconBuilder::with_id("zettel-tray")
        .tooltip(&format_tray_tooltip(&hk))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app_handle, event| {
            let menu_id = event.id().as_ref();
            log_info!("TRAY", "Tray menu clicked: '{menu_id}'");
            match menu_id {
                "toggle" => toggle_capture_window(app_handle, &state_menu),
                "open_vault" => {
                    let vault = state_menu.config.read().vault_path();
                    let _ = fs::create_dir_all(&vault);
                    platform::open_in_os(&vault);
                }
                "edit_config" => {
                    let cfg_path = config_file_path();
                    platform::open_in_os(&cfg_path);
                }
                "open_log" => {
                    logger::flush_logs();
                    let log_path = logger::active_log_file_path();
                    platform::open_in_os(&log_path);
                }
                "reindex" => {
                    let cfg = state_menu.config.read().clone();
                    state_menu.indexer.rebuild_and_watch(&cfg);
                }
                "autostart" => {
                    let desired = !platform::is_autostart_enabled();
                    if let Ok(actual) = platform::set_autostart_enabled(desired) {
                        let _ = autostart_ref.set_checked(actual);
                    } else {
                        let _ = autostart_ref.set_checked(platform::is_autostart_enabled());
                    }
                }
                "quit" => {
                    log_info!("APP", "User clicked Quit -> persisting draft snapshot and exiting");
                    state_menu.draft.lock().persist_snapshot();
                    logger::flush_logs();
                    app_handle.exit(0);
                }
                _ => {}
            }
        })
        .on_tray_icon_event(move |tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                log_debug!("TRAY", "Tray left-click -> toggling capture window");
                toggle_capture_window(tray.app_handle(), &state_click);
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        tray_builder = tray_builder.icon(icon);
    }

    tray_builder.build(app)?;
    Ok(())
}

/// 校验热重载读取到的 config.toml 文本：拒绝 0 字节截断写入瞬态与空 `vault_dir`
fn validate_hot_reload_config_str(raw: &str) -> Result<AppConfig, String> {
    if raw.trim().is_empty() {
        return Err("config.toml 内容为空或正处于编辑器截断重写瞬态".to_string());
    }
    let cfg = parse_config_str(raw)?;
    if cfg.vault_dir.trim().is_empty() {
        return Err("config.toml 中 vault_dir 为空".to_string());
    }
    Ok(cfg)
}

fn apply_hot_reload_from_disk(app: &AppHandle, state: &Arc<AppState>, cfg_path: &Path) {
    let Ok(raw) = fs::read_to_string(cfg_path) else {
        log_warn!("CONFIG", "Hot-reload: failed reading '{}'", cfg_path.display());
        return;
    };
    let mut new_cfg = match validate_hot_reload_config_str(&raw) {
        Ok(c) => c,
        Err(err) => {
            log_warn!(
                "CONFIG",
                "Hot-reload skipped (keeping previous config and index): {err}"
            );
            return;
        }
    };

    let prev_cfg = state.config.read().clone();
    if new_cfg == prev_cfg {
        return;
    }

    if new_cfg.logging != prev_cfg.logging {
        logger::apply_logging_config(&new_cfg.logging);
        log_info!(
            "CONFIG",
            "Hot-reloaded logging config: enabled={}, level='{}'",
            new_cfg.logging.enabled,
            new_cfg.logging.level
        );
    }

    if new_cfg.hotkey.toggle != prev_cfg.hotkey.toggle {
        log_info!(
            "CONFIG",
            "Hot-reloading global hotkey: '{}' -> '{}'",
            prev_cfg.hotkey.toggle,
            new_cfg.hotkey.toggle
        );
        match register_hotkey_from_config(
            app,
            &new_cfg.hotkey.toggle,
            Some(&prev_cfg.hotkey.toggle),
        ) {
            Ok(()) => {
                update_tray_hotkey_display(app, state, &new_cfg.hotkey.toggle);
            }
            Err(err) => {
                log_error!(
                    "CONFIG",
                    "Hot-reload hotkey '{}' failed ({err}); keeping previous hotkey '{}'",
                    new_cfg.hotkey.toggle,
                    prev_cfg.hotkey.toggle
                );
                new_cfg.hotkey.toggle = prev_cfg.hotkey.toggle.clone();
            }
        }
    }

    if new_cfg == prev_cfg {
        return;
    }

    let need_reindex = new_cfg.vault_dir != prev_cfg.vault_dir
        || new_cfg.ignore_dirs != prev_cfg.ignore_dirs
        || new_cfg.frontmatter.extra_tags != prev_cfg.frontmatter.extra_tags;

    *state.config.write() = new_cfg.clone();

    if new_cfg.ui.always_on_top_default != prev_cfg.ui.always_on_top_default {
        state
            .pinned
            .store(new_cfg.ui.always_on_top_default, Ordering::Relaxed);
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.set_always_on_top(new_cfg.ui.always_on_top_default);
        }
    }

    if new_cfg.ui.width != prev_cfg.ui.width || new_cfg.ui.height != prev_cfg.ui.height {
        if let Some(win) = app.get_webview_window("main") {
            if win.is_visible().unwrap_or(false) {
                platform::resize_window_on_current_monitor(
                    &win,
                    new_cfg.ui.width,
                    new_cfg.ui.height,
                );
            }
        }
    }

    if need_reindex {
        log_info!("CONFIG", "Vault or index rules changed -> triggering full reindex");
        state.indexer.rebuild_and_watch(&new_cfg);
    } else {
        log_info!("CONFIG", "Hot-reloaded config.toml successfully");
    }

    let _ = app.emit("app:config-updated", &new_cfg);
}

/// 监听同级 config.toml 保存事件（带 120ms 防抖合并），实时热重载快捷键、目录索引与界面配置
fn start_config_hot_reload_watcher(app: AppHandle, state: Arc<AppState>) {
    let cfg_path = config_file_path();
    let Some(parent_dir) = cfg_path.parent().map(|p| p.to_path_buf()) else {
        return;
    };
    let target_file_name = cfg_path.file_name().map(|n| n.to_os_string());

    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let state_for_worker = Arc::clone(&state);
    let cfg_path_for_worker = cfg_path.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("config-hot-reload-debouncer".to_string())
        .spawn(move || {
            const DEBOUNCE_WINDOW: Duration = Duration::from_millis(120);
            while rx.recv().is_ok() {
                loop {
                    match rx.recv_timeout(DEBOUNCE_WINDOW) {
                        Ok(()) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
                apply_hot_reload_from_disk(&app, &state_for_worker, &cfg_path_for_worker);
            }
        })
    {
        log_warn!("CONFIG", "Failed spawning config hot-reload debouncer thread: {e}");
        return;
    }

    let watcher_res = RecommendedWatcher::new(
        move |res: Result<Event, notify::Error>| {
            let Ok(event) = res else { return };
            if !matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_)) {
                return;
            }
            let hit = event
                .paths
                .iter()
                .any(|p| p.file_name() == target_file_name.as_deref());
            if hit {
                let _ = tx.send(());
            }
        },
        NotifyConfig::default(),
    );

    if let Ok(mut watcher) = watcher_res {
        if watcher.watch(&parent_dir, RecursiveMode::NonRecursive).is_ok() {
            *state.config_watcher.lock() = Some(watcher);
        }
    }
}

fn configure_main_window(win: &WebviewWindow, cfg: &AppConfig) {
    platform::apply_window_chrome(win);
    // 初始化阶段窗口尚处于隐藏态（visible: false），仅标记置顶属性，绝不触发显示或抢焦点
    let _ = win.set_always_on_top(cfg.ui.always_on_top_default);
}

pub fn run() {
    let mut builder = tauri::Builder::default().plugin(tauri_plugin_single_instance::init(
        |app, args, _cwd| {
            // 再次启动程序（或通过桌面快捷方式调用 `zettel-quick --toggle`）时，直接控制已驻留实例
            if let Some(state) = app.try_state::<Arc<AppState>>() {
                let want_toggle = args.iter().any(|a| a == "--toggle");
                let want_hide = args.iter().any(|a| a == "--hide");
                if want_toggle {
                    log_info!(
                        "APP",
                        "Second instance launch with --toggle (args={args:?}) -> toggling existing window"
                    );
                    toggle_capture_window(app, &state);
                } else if want_hide {
                    log_info!(
                        "APP",
                        "Second instance launch with --hide (args={args:?}) -> hiding existing window"
                    );
                    if let Some(win) = app.get_webview_window("main") {
                        let _ = win.hide();
                    }
                } else {
                    log_info!(
                        "APP",
                        "Second instance launch intercepted (args={args:?}) -> summoning existing window"
                    );
                    summon_window(app, &state);
                }
            } else {
                log_warn!(
                    "APP",
                    "Second instance launch intercepted before AppState ready (args={args:?})"
                );
            }
        },
    ));

    // Linux Wayland 会话由 XDG Desktop Portal GlobalShortcuts 接管全局快捷键，
    // 跳过 X11 专属的 global-shortcut 插件初始化（防止纯 Wayland 无 DISPLAY 时初始化失败）
    if !platform::is_wayland_session() {
        builder = builder.plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        if let Some(state) = app.try_state::<Arc<AppState>>() {
                            log_debug!("HOTKEY", "Global shortcut pressed: {shortcut:?}");
                            toggle_capture_window(app, &state);
                        }
                    }
                })
                .build(),
        );
    }

    let app = builder
        .setup(|app| {
            // 必须在 single_instance 插件完成主实例独占检查后再执行自启修复、配置加载、索引扫描与草稿恢复
            platform::heal_autostart_path_if_enabled();

            let (initial_cfg, is_first_init) = load_or_init_config();
            logger::apply_logging_config(&initial_cfg.logging);

            let indexer = VaultIndexer::new();
            let draft = DraftSession::new(draft_cache_path());
            let shared_state = Arc::new(AppState::new(initial_cfg.clone(), draft, indexer));

            app.manage(Arc::clone(&shared_state));
            shared_state.indexer.rebuild_and_watch(&initial_cfg);

            let handle = app.handle().clone();
            if let Some(win) = app.get_webview_window("main") {
                configure_main_window(&win, &initial_cfg);

                let win_handle = handle.clone();
                win.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        // 拦截 Alt+F4，转为归档当前卡片并隐藏回托盘，保持 WebView 热驻留
                        log_info!(
                            "WINDOW",
                            "CloseRequested (Alt+F4) intercepted -> requesting archive and hide"
                        );
                        api.prevent_close();
                        let _ = win_handle.emit("app:request-archive-and-hide", ());
                    }
                });
            }

            setup_tray(&handle, Arc::clone(&shared_state))?;
            if platform::is_wayland_session() {
                #[cfg(target_os = "linux")]
                platform::start_wayland_global_shortcut_portal(
                    handle.clone(),
                    Arc::clone(&shared_state),
                    initial_cfg.hotkey.toggle.clone(),
                );
            } else {
                let _ = register_hotkey_from_config(&handle, &initial_cfg.hotkey.toggle, None);
            }
            start_config_hot_reload_watcher(handle.clone(), Arc::clone(&shared_state));

            // 首次初始化完配置（或带 --show / --toggle 参数启动）时主动弹出一次卡片窗作为就绪反馈
            let launched_via_autostart = std::env::args().any(|a| a == "--autostart");
            let force_show = std::env::args().any(|a| a == "--show" || a == "--toggle");
            log_info!(
                "APP",
                "Tauri setup ready (is_first_init={is_first_init}, autostart={launched_via_autostart}, force_show={force_show})"
            );
            if (is_first_init && !launched_via_autostart) || force_show {
                summon_window(&handle, &shared_state);
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_initial_state,
            sync_draft,
            archive_card,
            discard_draft,
            recall_last_card,
            paste_clipboard_image,
            search_cards,
            search_tags,
            toggle_pin,
            hide_capture_window,
            log_frontend_event,
            notify_frontend_ready,
        ])
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| {
            log_error!("APP", "Fatal error building Tauri application: {e}");
            logger::flush_logs();
            panic!("启动 ZettelQuick 失败: {e}");
        });

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            if let Some(state) = app_handle.try_state::<Arc<AppState>>() {
                state.draft.lock().persist_snapshot();
            }
            logger::flush_logs();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_state(tmp_dir: &Path) -> AppState {
        let vault_dir = tmp_dir.join("vault");
        fs::create_dir_all(vault_dir.join("00-Inbox")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.vault_dir = vault_dir.to_string_lossy().into_owned();
        cfg = cfg.normalized();

        let draft = DraftSession::new(tmp_dir.join("draft.json"));
        let indexer = VaultIndexer::new();
        indexer.rebuild_and_watch(&cfg);
        AppState::new(cfg, draft, indexer)
    }

    #[test]
    fn validate_hot_reload_rejects_empty_and_blank_vault() {
        assert!(validate_hot_reload_config_str("").is_err());
        assert!(validate_hot_reload_config_str("   \r\n\t ").is_err());
        assert!(validate_hot_reload_config_str("vault_dir = \"\"\n").is_err());
        assert!(validate_hot_reload_config_str("vault_dir = \"   \"\n").is_err());
        assert!(validate_hot_reload_config_str("vault_dir = [unclosed").is_err());

        let ok = validate_hot_reload_config_str("vault_dir = 'C:\\Notes\\Vault'\n").unwrap();
        assert_eq!(ok.vault_dir, r"C:\Notes\Vault");
    }

    #[test]
    fn sync_draft_epoch_drops_stale_sync_after_archive_discard_and_recall() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "zettel_lib_epoch_test_{}",
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(1)
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        let state = make_test_state(&tmp_dir);
        assert_eq!(state.draft_epoch.load(Ordering::Acquire), 0);

        // 当前 epoch=0 同步成功，不传 epoch 也保持向后兼容
        assert!(state.sync_draft_with_epoch("Card A".to_string(), 0, Some(0)));
        assert!(state.sync_draft_with_epoch("Card A v2".to_string(), 0, None));
        assert_eq!(state.draft.lock().content, "Card A v2");

        // 归档完成后 epoch 递增为 1，旧 epoch=0 的延迟 sync_draft 必须被丢弃
        let (outcome, has_last, epoch1) = state
            .archive_card_inner("Card A final".to_string(), 0)
            .unwrap();
        assert!(matches!(outcome, ArchiveOutcome::Saved { .. }));
        assert!(has_last);
        assert_eq!(epoch1, 1);
        assert!(
            !state.sync_draft_with_epoch("Stale overwrite".to_string(), 0, Some(0)),
            "stale epoch=0 sync must be rejected"
        );
        assert!(state.draft.lock().content.is_empty());

        // 唤回上一张卡片推进 epoch 到 2
        let (recalled, epoch2) = state.recall_last_card_inner().unwrap();
        assert_eq!(epoch2, 2);
        assert_eq!(recalled.raw_body, "Card A final");
        assert!(!state.sync_draft_with_epoch("Old epoch=1".to_string(), 0, Some(1)));

        // 放弃草稿推进 epoch 到 3
        let (has_last_after_discard, epoch3) = state.discard_draft_inner();
        assert!(has_last_after_discard);
        assert_eq!(epoch3, 3);
        assert!(!state.sync_draft_with_epoch("Old epoch=2".to_string(), 0, Some(2)));
        assert!(state.sync_draft_with_epoch("Fresh card".to_string(), 0, Some(3)));
        assert_eq!(state.draft.lock().content, "Fresh card");

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn app_state_respects_always_on_top_default_setting() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "zettel_lib_pin_test_{}",
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(2)
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        let mut cfg = AppConfig::default();
        cfg.ui.always_on_top_default = false;
        let state = AppState::new(
            cfg,
            DraftSession::new(tmp_dir.join("draft.json")),
            VaultIndexer::new(),
        );
        assert!(!state.pinned.load(Ordering::Relaxed));

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
