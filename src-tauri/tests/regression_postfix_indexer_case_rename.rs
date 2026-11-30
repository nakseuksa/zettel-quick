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
fn repro_postfix_windows_case_only_dir_rename_duplicates_cards_and_tags() {
    let root = unique_temp_dir("zettel_repro_case_dir_rename");
    let vault = root.0.join("vault");
    let old_dir = vault.join("Topics");
    fs::create_dir_all(&old_dir).unwrap();

    fs::write(
        old_dir.join("20261128120000-CaseCard.md"),
        "---\nid: \"20261128120000\"\ntags:\n  - \"CaseTag\"\naliases:\n  - \"CaseCard\"\n---\nBody #CaseTag\n",
    )
    .unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();

    let indexer = VaultIndexer::new();
    indexer.rebuild_and_watch(&cfg);

    assert_eq!(indexer.search_cards("CaseCard", 10).len(), 1);
    assert_eq!(indexer.search_tags("CaseTag", 10)[0].count, 1);

    // Case-only rename on Windows NTFS: "Topics" -> "topics"
    let new_dir = vault.join("topics");
    fs::rename(&old_dir, &new_dir).unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let cards = indexer.search_cards("CaseCard", 10);
        if cards.iter().any(|c| c.rel_path == "topics/20261128120000-CaseCard.md") {
            // Allow any companion event in batch to settle
            thread::sleep(Duration::from_millis(200));
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    let cards = indexer.search_cards("CaseCard", 10);
    let tags = indexer.search_tags("CaseTag", 10);
    assert_eq!(
        cards.len(),
        1,
        "Case-only directory rename ('Topics' -> 'topics') duplicated card entries in indexer! cards={cards:?}"
    );
    assert_eq!(
        tags[0].count, 1,
        "Case-only directory rename doubled tag count! tags={tags:?}"
    );
}

#[test]
fn repro_postfix_windows_case_only_file_rename_duplicates_cards_and_tags() {
    let root = unique_temp_dir("zettel_repro_case_file_rename");
    let vault = root.0.join("vault");
    fs::create_dir_all(&vault).unwrap();

    let old_file = vault.join("20261128120500-AlphaNote.md");
    fs::write(
        &old_file,
        "---\nid: \"20261128120500\"\ntags:\n  - \"AlphaTag\"\naliases:\n  - \"AlphaNote\"\n---\nBody #AlphaTag\n",
    )
    .unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();

    let indexer = VaultIndexer::new();
    indexer.rebuild_and_watch(&cfg);

    assert_eq!(indexer.search_cards("AlphaNote", 10).len(), 1);
    assert_eq!(indexer.search_tags("AlphaTag", 10)[0].count, 1);

    // Case-only file rename on Windows NTFS: "AlphaNote.md" -> "alphanote.md"
    let new_file = vault.join("20261128120500-alphanote.md");
    fs::rename(&old_file, &new_file).unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let cards = indexer.search_cards("AlphaNote", 10);
        if cards.iter().any(|c| c.stem == "20261128120500-alphanote") {
            thread::sleep(Duration::from_millis(200));
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    let cards = indexer.search_cards("AlphaNote", 10);
    let tags = indexer.search_tags("AlphaTag", 10);
    assert_eq!(
        cards.len(),
        1,
        "Case-only file rename ('AlphaNote.md' -> 'alphanote.md') duplicated card entries in indexer! cards={cards:?}"
    );
    assert_eq!(
        tags[0].count, 1,
        "Case-only file rename doubled tag count! tags={tags:?}"
    );
}
