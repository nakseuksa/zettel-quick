use std::fs;
use std::path::PathBuf;
use zettel_quick_lib::config::AppConfig;
use zettel_quick_lib::draft::DraftSession;
use zettel_quick_lib::writer::{archive_session, ArchiveOutcome};

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn unique_temp_dir(prefix: &str) -> TempDirGuard {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{}", std::process::id(), nanos));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    TempDirGuard(dir)
}

#[test]
fn repro_postfix_crash_snapshot_restores_deleted_active_recall_and_allows_recall() {
    let root = unique_temp_dir("zettel_repro_deleted_recall_crash");
    let vault = root.0.join("vault");
    fs::create_dir_all(&vault).unwrap();
    let draft_file = root.0.join("draft.json");

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();

    let card_path: PathBuf;
    {
        let mut session = DraftSession::new(draft_file.clone());
        let res = archive_session(&cfg, &mut session, "Original card body".to_string(), 0).unwrap();
        card_path = match res {
            ArchiveOutcome::Saved { file_path, .. } => PathBuf::from(file_path),
            other => panic!("expected Saved, got {other:?}"),
        };

        // Enter recall mode, clear editor (intending to discard/delete or empty), and persist snapshot before crash/quit
        session.begin_recall_last().unwrap();
        session.update_content(String::new(), 0);
    }

    // Externally delete the recalled file while app is closed
    fs::remove_file(&card_path).unwrap();
    assert!(!card_path.exists());

    // Restart app: restore_crash_snapshot_if_any loads draft.json
    let mut restored = DraftSession::new(draft_file);

    // Now user presses Alt+Up on empty editor (or checks recall state):
    // begin_recall_last() hits `if let Some(active) = &self.active_recall { return Ok(active.clone()); }`
    // WITHOUT checking if the file still exists on disk!
    let recall_res = restored.begin_recall_last();
    assert!(
        recall_res.is_err(),
        "begin_recall_last() succeeded for an externally DELETED card after crash snapshot restore! returned={recall_res:?}, active_recall={:?}",
        restored.active_recall
    );
}

#[test]
fn repro_postfix_in_session_recall_ignores_external_delete_or_edit_after_clearing_editor() {
    let root = unique_temp_dir("zettel_repro_deleted_recall_live");
    let vault = root.0.join("vault");
    fs::create_dir_all(&vault).unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();
    let mut session = DraftSession::new(root.0.join("draft.json"));

    let res = archive_session(&cfg, &mut session, "Card V1".to_string(), 0).unwrap();
    let card_path = match res {
        ArchiveOutcome::Saved { file_path, .. } => PathBuf::from(file_path),
        other => panic!("expected Saved, got {other:?}"),
    };

    // Recall card, clear editor content via sync_draft, then external editor deletes the file
    session.begin_recall_last().unwrap();
    session.update_content(String::new(), 0);
    fs::remove_file(&card_path).unwrap();

    let recall_res = session.begin_recall_last();
    assert!(
        recall_res.is_err(),
        "begin_recall_last() returned Ok for deleted file when active_recall was already set! got={recall_res:?}"
    );
}
