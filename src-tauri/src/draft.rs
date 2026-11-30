use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// 最近一张已成功落盘归档的卡片元数据，用于支持 Alt+Up 唤回原地修订
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LastArchivedCard {
    pub file_path: PathBuf,
    pub id: String,
    pub created: String,
    pub raw_body: String,
    pub target_index: usize,
    #[serde(default)]
    pub disk_fingerprint: Option<String>,
}

pub fn compute_content_fingerprint(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{}:{hash:016x}", bytes.len())
}

/// 持久化到 %LOCALAPPDATA%\ZettelQuick\draft.json 的防崩溃恢复快照
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CrashDraftSnapshot {
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub target_index: usize,
    #[serde(default)]
    pub pasted_images: Vec<PathBuf>,
    #[serde(default)]
    pub active_recall: Option<LastArchivedCard>,
}

/// 内存态草稿与修订会话状态机
#[derive(Debug, Default)]
pub struct DraftSession {
    pub content: String,
    pub target_index: usize,
    pub session_pasted_images: Vec<PathBuf>,
    pub active_recall: Option<LastArchivedCard>,
    pub last_archived: Option<LastArchivedCard>,
    draft_file: PathBuf,
}

impl DraftSession {
    pub fn new(draft_file: PathBuf) -> Self {
        let mut session = Self {
            draft_file,
            ..Default::default()
        };
        session.restore_crash_snapshot_if_any();
        session
    }

    fn restore_crash_snapshot_if_any(&mut self) {
        if !self.draft_file.exists() {
            return;
        }
        match fs::read_to_string(&self.draft_file) {
            Ok(raw) => match serde_json::from_str::<CrashDraftSnapshot>(&raw) {
                Ok(snap) => {
                    let valid_active_recall = match snap.active_recall {
                        Some(recall) if recall.file_path.exists() => Some(recall),
                        Some(recall) => {
                            crate::log_warn!(
                                "DRAFT",
                                "Crash snapshot active_recall '{}' no longer exists on disk -> dropping recall state",
                                recall.file_path.display()
                            );
                            None
                        }
                        None => None,
                    };
                    if !snap.content.trim().is_empty()
                        || valid_active_recall.is_some()
                        || !snap.pasted_images.is_empty()
                    {
                        crate::log_info!(
                            "DRAFT",
                            "Restored unsaved crash draft from '{}': chars={}, target_index={}, pasted_images={}, recalling={}",
                            self.draft_file.display(),
                            snap.content.chars().count(),
                            snap.target_index,
                            snap.pasted_images.len(),
                            valid_active_recall.is_some()
                        );
                        self.content = snap.content;
                        self.target_index = snap.target_index;
                        self.session_pasted_images = snap.pasted_images;
                        self.active_recall = valid_active_recall;
                        return;
                    }
                }
                Err(e) => {
                    crate::log_warn!(
                        "DRAFT",
                        "Invalid crash draft snapshot '{}': {e} -> cleaning up",
                        self.draft_file.display()
                    );
                }
            },
            Err(e) => {
                crate::log_warn!(
                    "DRAFT",
                    "Failed reading crash draft snapshot '{}': {e}",
                    self.draft_file.display()
                );
            }
        }
        let _ = fs::remove_file(&self.draft_file);
    }

    pub fn persist_snapshot(&self) {
        if self.content.trim().is_empty()
            && self.active_recall.is_none()
            && self.session_pasted_images.is_empty()
        {
            let _ = fs::remove_file(&self.draft_file);
            return;
        }
        let snap = CrashDraftSnapshot {
            content: self.content.clone(),
            target_index: self.target_index,
            pasted_images: self.session_pasted_images.clone(),
            active_recall: self.active_recall.clone(),
        };
        if let Ok(json) = serde_json::to_string(&snap) {
            if let Some(parent) = self.draft_file.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Err(e) = write_file_atomic(&self.draft_file, json.as_bytes()) {
                crate::log_warn!(
                    "DRAFT",
                    "Failed writing crash snapshot '{}': {e}",
                    self.draft_file.display()
                );
            } else {
                crate::log_debug!(
                    "DRAFT",
                    "Synced crash snapshot: chars={}, target_index={}, pasted_images={}, recalling={}",
                    self.content.chars().count(),
                    self.target_index,
                    self.session_pasted_images.len(),
                    self.active_recall.is_some()
                );
            }
        }
    }

    pub fn update_content(&mut self, content: String, target_index: usize) {
        self.content = content;
        self.target_index = target_index;
        self.persist_snapshot();
    }

    pub fn record_pasted_image(&mut self, img_path: PathBuf) {
        self.session_pasted_images.push(img_path);
        self.persist_snapshot();
    }

    /// 开始修订最近一张已保存的卡片（要求当前草稿为空且原文件仍存在）
    pub fn begin_recall_last(&mut self) -> Result<LastArchivedCard, String> {
        if !self.content.trim().is_empty() {
            return Err("当前草稿非空，仅在空白编辑框下可唤回上一张卡片".to_string());
        }
        let mut last = self
            .active_recall
            .clone()
            .or_else(|| self.last_archived.clone())
            .ok_or_else(|| "本次会话暂无可唤回的上一张卡片".to_string())?;

        if !last.file_path.exists() {
            crate::log_warn!(
                "DRAFT",
                "Recall requested, but previous card '{}' no longer exists on disk",
                last.file_path.display()
            );
            self.active_recall = None;
            self.last_archived = None;
            self.persist_snapshot();
            return Err("上一张卡片文件在磁盘上已被移动或删除".to_string());
        }

        if let Ok(disk_text) = fs::read_to_string(&last.file_path) {
            let current_fp = compute_content_fingerprint(&disk_text);
            if let Some(ref recorded_fp) = last.disk_fingerprint {
                if recorded_fp != &current_fp {
                    let parsed_body = crate::writer::split_leading_frontmatter(&disk_text)
                        .map(|(_, body)| body)
                        .unwrap_or_else(|| disk_text.strip_prefix('\u{feff}').unwrap_or(&disk_text));
                    let normalized_body = parsed_body
                        .replace("\r\n", "\n")
                        .trim_end_matches('\n')
                        .to_string();
                    crate::log_info!(
                        "DRAFT",
                        "External edit detected on '{}' during recall: syncing latest body from disk (old_chars={}, new_chars={})",
                        last.file_path.display(),
                        last.raw_body.chars().count(),
                        normalized_body.chars().count()
                    );
                    last.raw_body = normalized_body;
                    last.disk_fingerprint = Some(current_fp);
                    if self.last_archived.is_some() {
                        self.last_archived = Some(last.clone());
                    }
                }
            }
        }

        crate::log_info!(
            "DRAFT",
            "Entered recall-last mode: id='{}', file='{}', chars={}",
            last.id,
            last.file_path.display(),
            last.raw_body.chars().count()
        );
        self.content = last.raw_body.clone();
        self.target_index = last.target_index;
        self.active_recall = Some(last.clone());
        Ok(last)
    }

    /// 正常归档完成后重置草稿，不删除已落盘引用的截图
    pub fn complete_archive(&mut self, saved: Option<LastArchivedCard>) {
        self.content.clear();
        self.session_pasted_images.clear();
        self.active_recall = None;
        self.last_archived = saved;
        let _ = fs::remove_file(&self.draft_file);
    }

    /// 主动放弃当前草稿（Ctrl+Shift+Backspace）：清理本次草稿未被引用的孤儿截图，保留已存上一张卡不动
    pub fn discard_current_draft(&mut self) {
        let orphan_count = self.session_pasted_images.len();
        let was_recalling = self.active_recall.is_some();
        let discarded_chars = self.content.chars().count();
        for orphan in self.session_pasted_images.drain(..) {
            remove_if_exists(&orphan);
        }
        self.content.clear();
        self.active_recall = None;
        let _ = fs::remove_file(&self.draft_file);
        if discarded_chars > 0 || orphan_count > 0 || was_recalling {
            crate::log_info!(
                "DRAFT",
                "Discarded draft: chars={discarded_chars}, orphan_images_deleted={orphan_count}, cancelled_recall={was_recalling}"
            );
        }
    }
}

fn write_file_atomic(target: &Path, data: &[u8]) -> std::io::Result<()> {
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "draft.json".to_string());
    let tmp_path = target.with_file_name(format!("{file_name}.tmp.{}", std::process::id()));
    if let Err(e) = fs::write(&tmp_path, data) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(())
}

fn remove_if_exists(path: &Path) {
    if path.exists() {
        let _ = fs::remove_file(path);
    }
}
