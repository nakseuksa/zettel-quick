use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zettel_quick_lib::config::AppConfig;
use zettel_quick_lib::indexer::VaultIndexer;

fn unique_temp_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("zettel_repro_{name}_{nanos}"))
}

#[test]
fn repro_relative_vault_dir_breaks_watcher_and_duplicates_cards() {
    let base = unique_temp_dir("rel_vault");
    let dot_parent = base.join(".portable_dir");
    let vault_nodot = base.join("vault");
    let vault_dot = dot_parent.join("vault");
    fs::create_dir_all(&vault_nodot).unwrap();
    fs::create_dir_all(&vault_dot).unwrap();

    fs::write(vault_nodot.join("card_a.md"), "# Initial Title\n#tag_one\n").unwrap();
    fs::write(vault_dot.join("card_b.md"), "# Initial B\n").unwrap();

    let orig_cwd = std::env::current_dir().unwrap();

    // Case 1: relative vault_dir ("vault") -> watcher emits absolute path, strip_prefix fails,
    // inserting duplicate card entry and doubling tag count.
    std::env::set_current_dir(&base).unwrap();
    let mut cfg1 = AppConfig::default();
    cfg1.vault_dir = "vault".to_string();
    let indexer1 = VaultIndexer::new();
    indexer1.rebuild_and_watch(&cfg1);

    fs::write(vault_nodot.join("card_a.md"), "# Updated Title\n#tag_one\n").unwrap();
    thread::sleep(Duration::from_millis(1200));

    let cards1 = indexer1.search_cards("", 20);
    let tags1 = indexer1.search_tags("tag_one", 10);

    // Case 2: relative vault_dir nested under a dot-prefixed ancestor (e.g. ".portable_dir/vault")
    // -> strip_prefix fails, should_ignore_path falls back to full path and drops all watcher events.
    std::env::set_current_dir(&dot_parent).unwrap();
    let mut cfg2 = AppConfig::default();
    cfg2.vault_dir = "vault".to_string();
    let indexer2 = VaultIndexer::new();
    indexer2.rebuild_and_watch(&cfg2);

    fs::write(vault_dot.join("card_new.md"), "# Brand New Card\n").unwrap();
    thread::sleep(Duration::from_millis(1200));

    let cards2 = indexer2.search_cards("Brand New Card", 10);

    let _ = std::env::set_current_dir(&orig_cwd);
    let _ = fs::remove_dir_all(&base);

    let mut failures = Vec::new();
    if cards1.len() != 1 {
        failures.push(format!(
            "Case 1: Relative vault_dir caused duplicate card entries after watcher update (expected 1, got {}): {cards1:?}",
            cards1.len()
        ));
    }
    if tags1.first().map(|t| t.count) != Some(1) {
        failures.push(format!(
            "Case 1: Relative vault_dir inflated tag count after watcher update: {tags1:?}"
        ));
    }
    if cards2.len() != 1 {
        failures.push(format!(
            "Case 2: Relative vault_dir under dot-prefixed ancestor dropped new card from watcher (expected 1, got {}): {cards2:?}",
            cards2.len()
        ));
    }

    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
