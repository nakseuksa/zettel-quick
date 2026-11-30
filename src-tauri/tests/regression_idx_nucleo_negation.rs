use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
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
fn repro_nucleo_pattern_parse_negates_bang_prefixed_card_query() {
    let vault = unique_temp_dir("nucleo_bang");
    fs::create_dir_all(&vault).unwrap();

    // Common Obsidian convention: prefix index/MOC notes with '!' to pin at top
    fs::write(vault.join("!important.md"), "# !important\n重要索引卡片\n").unwrap();
    fs::write(vault.join("daily_log.md"), "# Daily Log\n普通日常记录\n").unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();

    let indexer = VaultIndexer::new();
    indexer.rebuild_and_watch(&cfg);

    let results = indexer.search_cards("!important", 8);

    let _ = fs::remove_dir_all(&vault);

    assert!(
        results.iter().any(|c| c.stem == "!important"),
        "Searching '!important' excluded '!important.md' due to Pattern::parse fzf negation syntax! got: {results:?}"
    );
}
