use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};
use zettel_quick_lib::config::AppConfig;
use zettel_quick_lib::indexer::VaultIndexer;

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
fn repro_directory_rename_drops_all_cards_from_indexer() {
    let root = unique_temp_dir("zettel_repro_dir_rename");
    let vault = root.0.join("vault");
    let inbox = vault.join("00-Inbox");
    fs::create_dir_all(&inbox).unwrap();

    fs::write(
        inbox.join("20261128120000-AlphaCard.md"),
        "---\nid: \"20261128120000\"\ntags:\n  - \"DirRenameTag\"\naliases:\n  - \"AlphaCard\"\n---\nBody text #DirRenameTag\n",
    )
    .unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();

    let indexer = VaultIndexer::new();
    indexer.rebuild_and_watch(&cfg);

    assert_eq!(indexer.search_cards("AlphaCard", 10).len(), 1);
    assert_eq!(indexer.search_tags("DirRenameTag", 10)[0].count, 1);

    // Rename folder inside vault (common Obsidian / Explorer action)
    let archive = vault.join("01-Archive");
    fs::rename(&inbox, &archive).unwrap();

    // Wait for notify watcher to process the rename events (wait up to 3s for old path purge or new path arrival)
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let cards = indexer.search_cards("AlphaCard", 10);
        if cards.is_empty() {
            // Watcher processed the old directory removal; give extra time for any companion To-event
            thread::sleep(Duration::from_millis(400));
            break;
        }
        if cards.iter().any(|c| c.rel_path == "01-Archive/20261128120000-AlphaCard.md") {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    let after_cards = indexer.search_cards("AlphaCard", 10);
    let after_tags = indexer.search_tags("DirRenameTag", 10);
    assert_eq!(
        after_cards.len(),
        1,
        "Expected AlphaCard to remain indexed after folder rename 00-Inbox -> 01-Archive, got: {after_cards:?}; tags: {after_tags:?}"
    );
    assert_eq!(after_cards[0].rel_path, "01-Archive/20261128120000-AlphaCard.md");
}

#[test]
fn repro_directory_move_into_vault_is_never_indexed() {
    let root = unique_temp_dir("zettel_repro_dir_move_in");
    let vault = root.0.join("vault");
    let staging = root.0.join("staging_dir");
    fs::create_dir_all(&vault).unwrap();
    fs::create_dir_all(&staging).unwrap();

    fs::write(
        staging.join("20261128120500-BetaCard.md"),
        "---\nid: \"20261128120500\"\ntags:\n  - \"MovedInTag\"\naliases:\n  - \"BetaCard\"\n---\nBody text #MovedInTag\n",
    )
    .unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();

    let indexer = VaultIndexer::new();
    indexer.rebuild_and_watch(&cfg);
    assert_eq!(indexer.search_cards("BetaCard", 10).len(), 0);

    // Move an existing folder containing cards into the vault
    let dest_dir = vault.join("20-Literature");
    fs::rename(&staging, &dest_dir).unwrap();

    let deadline = Instant::now() + Duration::from_millis(1200);
    while Instant::now() < deadline {
        if !indexer.search_cards("BetaCard", 10).is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    let cards = indexer.search_cards("BetaCard", 10);
    assert_eq!(
        cards.len(),
        1,
        "Expected BetaCard inside moved-in folder 20-Literature to be indexed by watcher, got: {cards:?}"
    );
}
