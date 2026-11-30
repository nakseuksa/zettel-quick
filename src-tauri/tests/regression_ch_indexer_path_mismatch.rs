use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use zettel_quick_lib::config::AppConfig;
use zettel_quick_lib::indexer::VaultIndexer;

static CWD_LOCK: Mutex<()> = Mutex::new(());

struct CwdGuard(PathBuf);
impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.0);
    }
}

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
fn repro_relative_vault_dir_duplicates_cards_and_leaves_undeletable_ghosts() {
    let _lock = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let orig_cwd = std::env::current_dir().unwrap();
    // Declare root BEFORE _cwd_guard so _cwd_guard drops first, restoring CWD before TempDirGuard deletes root.
    let root = unique_temp_dir("zettel_repro_rel_only");
    let _cwd_guard = CwdGuard(orig_cwd);

    let vault_abs = root.0.join("rel_vault");
    fs::create_dir_all(&vault_abs).unwrap();
    let card_path = vault_abs.join("20261128121000-RelNote.md");
    fs::write(
        &card_path,
        "---\nid: \"20261128121000\"\ntags:\n  - \"RelTag\"\naliases:\n  - \"RelNote\"\n---\nBody\n",
    )
    .unwrap();

    std::env::set_current_dir(&root.0).unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = "rel_vault".to_string();

    let indexer = VaultIndexer::new();
    indexer.rebuild_and_watch(&cfg);
    assert_eq!(indexer.search_cards("RelNote", 10).len(), 1);

    // Modify the card externally -> watcher fires with absolute path while scan stored relative key
    fs::write(
        &card_path,
        "---\nid: \"20261128121000\"\ntags:\n  - \"RelTag\"\naliases:\n  - \"RelNoteUpdated\"\n---\nBody\n",
    )
    .unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if !indexer.search_cards("RelNoteUpdated", 10).is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    let cards = indexer.search_cards("RelNote", 10);
    let tag_count = indexer.search_tags("RelTag", 10)[0].count;

    // Delete the card externally
    fs::remove_file(&card_path).unwrap();
    thread::sleep(Duration::from_millis(500));
    let after_del = indexer.search_cards("RelNote", 10);

    assert!(
        cards.len() == 1 && tag_count == 1 && after_del.is_empty(),
        "Relative vault_dir caused watcher path mismatch! after_modify_cards={cards:?}, tag_count={tag_count}, ghost_cards_after_delete={after_del:?}"
    );
}

#[test]
fn repro_relative_vault_under_dot_ancestor_blinds_watcher_completely() {
    let _lock = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let orig_cwd = std::env::current_dir().unwrap();
    let root = unique_temp_dir("zettel_repro_dot_ancestor");
    let _cwd_guard = CwdGuard(orig_cwd);

    let dot_parent = root.0.join(".portable_env");
    let vault_abs = dot_parent.join("vault");
    fs::create_dir_all(&vault_abs).unwrap();

    std::env::set_current_dir(&dot_parent).unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = "vault".to_string();

    let indexer = VaultIndexer::new();
    indexer.rebuild_and_watch(&cfg);

    // Create a brand new card inside the vault -> strip_prefix("vault") fails on watcher's absolute path,
    // falls back to full path containing `.portable_env`, and should_ignore_path drops the event!
    fs::write(
        vault_abs.join("20261128121500-HiddenParentCard.md"),
        "---\naliases:\n  - \"HiddenParentCard\"\n---\n# HiddenParentCard\n",
    )
    .unwrap();

    let deadline = Instant::now() + Duration::from_millis(1200);
    while Instant::now() < deadline {
        if !indexer.search_cards("HiddenParentCard", 10).is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    let cards = indexer.search_cards("HiddenParentCard", 10);
    assert_eq!(
        cards.len(),
        1,
        "Watcher ignored new card because failed strip_prefix exposed ancestor '.portable_env' to should_ignore_path: {cards:?}"
    );
}
