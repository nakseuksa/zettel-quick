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
fn repro_directory_rename_drops_indexed_cards_and_tags() {
    let vault = unique_temp_dir("dir_rename");
    let _ = fs::remove_dir_all(&vault);
    let old_dir = vault.join("00-Inbox");
    let new_dir = vault.join("01-Renamed");
    fs::create_dir_all(&old_dir).unwrap();

    fs::write(
        old_dir.join("20261128100000-双链测试卡.md"),
        "---\ntags:\n  - \"知识网络\"\naliases:\n  - \"双链测试卡\"\n---\n正文内容 #文件夹重命名测试\n",
    )
    .unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();

    let indexer = VaultIndexer::new();
    indexer.rebuild_and_watch(&cfg);

    // Confirm initial index contains the card and its tags
    assert_eq!(indexer.search_cards("双链测试卡", 8).len(), 1);
    assert!(indexer
        .search_tags("文件夹重命名测试", 8)
        .iter()
        .any(|t| t.tag == "文件夹重命名测试"));

    // Rename directory inside the vault (e.g. via Explorer / Obsidian)
    fs::rename(&old_dir, &new_dir).unwrap();

    // Give RecommendedWatcher ample time to process Windows ReadDirectoryChangesW events
    thread::sleep(Duration::from_millis(1200));

    let cards_after = indexer.search_cards("双链测试卡", 8);
    let tags_after = indexer.search_tags("文件夹重命名测试", 8);

    let _ = fs::remove_dir_all(&vault);

    assert_eq!(
        cards_after.len(),
        1,
        "Card inside renamed directory vanished from search_cards! got: {cards_after:?}"
    );
    assert!(
        tags_after.iter().any(|t| t.tag == "文件夹重命名测试"),
        "Tag inside renamed directory vanished from search_tags! got: {tags_after:?}"
    );
}
