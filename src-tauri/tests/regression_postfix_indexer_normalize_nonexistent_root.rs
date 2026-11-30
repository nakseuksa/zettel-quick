use std::fs;
use std::path::Path;
use zettel_quick_lib::config::AppConfig;
use zettel_quick_lib::indexer::VaultIndexer;
use zettel_quick_lib::logger;

#[test]
fn repro_postfix_normalize_vault_root_doubles_path_on_missing_drive() {
    // Pick a drive letter that does not exist on this machine
    let missing_drive = ['Q', 'W', 'X', 'Y', 'Z']
        .into_iter()
        .find(|d| !Path::new(&format!("{d}:\\")).exists())
        .expect("need at least one unused drive letter for test");

    let tmp_log_dir = std::env::temp_dir().join(format!(
        "zettel_repro_norm_log_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_log_dir);
    fs::create_dir_all(&tmp_log_dir).unwrap();

    std::env::set_var("ZETTEL_LOG_DIR", &tmp_log_dir);
    logger::init_early_logger();

    let mut cfg = AppConfig::default();
    let raw_vault = format!("{missing_drive}:\\OfflineDrive\\MyVault");
    cfg.vault_dir = raw_vault.clone();

    let indexer = VaultIndexer::new();
    indexer.rebuild_and_watch(&cfg);
    logger::flush_logs();

    let log_text = fs::read_to_string(logger::active_log_file_path()).unwrap_or_default();
    std::env::remove_var("ZETTEL_LOG_DIR");
    let _ = fs::remove_dir_all(&tmp_log_dir);

    let doubled = format!("{raw_vault}\\OfflineDrive\\MyVault");
    assert!(
        !log_text.contains(&doubled),
        "normalize_vault_root doubled non-existent root path '{raw_vault}' -> '{doubled}'!\nLog output:\n{log_text}"
    );
}
