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
fn repro_recall_case_only_title_edit_causes_spurious_collision_suffix_on_windows() {
    let root = unique_temp_dir("zettel_repro_case_collision");
    let vault = root.0.join("vault");
    fs::create_dir_all(&vault).unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();
    let mut session = DraftSession::new(root.0.join("draft.json"));

    // 1. Archive initial card with mixed-case title
    let res1 = archive_session(&cfg, &mut session, "Hello World\nInitial body".to_string(), 0).unwrap();
    let (first_path, first_name) = match res1 {
        ArchiveOutcome::Saved { file_path, filename, .. } => (PathBuf::from(file_path), filename),
        other => panic!("expected Saved, got {other:?}"),
    };
    assert!(first_path.exists());
    assert!(first_name.ends_with("-Hello World.md"));

    // 2. Recall the card (Alt+Up) and fix only the letter casing of the title ("Hello World" -> "hello world")
    let recalled = session.begin_recall_last().unwrap();
    let expected_name = format!("{}-hello world.md", recalled.id);

    let res2 = archive_session(&cfg, &mut session, "hello world\nInitial body".to_string(), 0).unwrap();
    let (second_path, second_name) = match res2 {
        ArchiveOutcome::Saved { file_path, filename, updated_existing } => {
            assert!(updated_existing);
            (PathBuf::from(file_path), filename)
        }
        other => panic!("expected Saved, got {other:?}"),
    };

    assert!(second_path.exists());
    // On Windows NTFS (case-insensitive), resolve_unique_md_path sees primary "hello world.md"
    // already exists (matching "Hello World.md"), and Path::eq is case-sensitive so ignore_existing
    // does NOT match, causing a false `_1` collision suffix on the user's own card!
    assert_eq!(
        second_name,
        expected_name,
        "Recalling own card and changing only title casing falsely collided and produced '{second_name}' instead of '{expected_name}'"
    );
}

#[test]
fn repro_recall_mode_persist_snapshot_loses_edits_and_pasted_images_on_quit() {
    let root = unique_temp_dir("zettel_repro_recall_persist");
    let vault = root.0.join("vault");
    let attach = vault.join("attachments");
    fs::create_dir_all(&attach).unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();
    let draft_file = root.0.join("draft.json");

    {
        let mut session = DraftSession::new(draft_file.clone());
        archive_session(&cfg, &mut session, "Original card".to_string(), 0).unwrap();

        // Enter recall mode (Alt+Up), edit text, and paste a screenshot
        session.begin_recall_last().unwrap();
        let img = attach.join("Pasted image 20261128120000.png");
        fs::write(&img, b"fake_png_bytes").unwrap();
        session.record_pasted_image(img.clone());
        session.update_content(
            "Original card\nUnsaved 500-word revision + ![[Pasted image 20261128120000.png]]".to_string(),
            0,
        );

        // Simulate Tray -> Quit (`state_menu.draft.lock().persist_snapshot()`)
        session.persist_snapshot();
    }

    // Next startup: DraftSession::new loads crash/quit snapshot
    let restored = DraftSession::new(draft_file);
    assert!(
        restored.content.contains("Unsaved 500-word revision"),
        "Recall-mode revisions and pasted image tracking were silently discarded by persist_snapshot()! restored.content={:?}, pasted={:?}",
        restored.content,
        restored.session_pasted_images
    );
}

#[test]
fn repro_paste_image_on_empty_draft_loses_crash_tracking() {
    let root = unique_temp_dir("zettel_repro_paste_empty");
    let attach = root.0.join("attachments");
    fs::create_dir_all(&attach).unwrap();
    let draft_file = root.0.join("draft.json");

    {
        let mut session = DraftSession::new(draft_file.clone());
        let img = attach.join("Pasted image 20261128120001.png");
        fs::write(&img, b"fake_png_bytes").unwrap();
        // `paste_clipboard_image_to_vault` calls `record_pasted_image` BEFORE frontend syncs text (within 600ms debounce)
        session.record_pasted_image(img.clone());
    }

    let restored = DraftSession::new(draft_file);
    assert_eq!(
        restored.session_pasted_images.len(),
        1,
        "Pasted image tracking was dropped from draft.json because content was still empty during 600ms debounce window!"
    );
}
