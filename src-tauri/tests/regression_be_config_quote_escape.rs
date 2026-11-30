use std::fs;
use zettel_quick_lib::config::{load_or_init_config, parse_config_str, render_commented_config_toml};

#[test]
fn repro_render_config_with_apostrophe_in_vault_path_breaks_toml() {
    let tmp = std::env::temp_dir().join(format!(
        "zettel_repro_quote_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    let vault_with_quote = tmp.join("Bob's Vault");
    fs::create_dir_all(&vault_with_quote).unwrap();

    // 1. 直接验证 render_commented_config_toml + parse_config_str 往返解析失败
    let rendered = render_commented_config_toml(&vault_with_quote);
    let parsed = parse_config_str(&rendered).expect(
        "Generated config.toml must be valid TOML even when vault_dir contains an apostrophe (')",
    );
    assert_eq!(parsed.vault_path(), vault_with_quote);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn repro_load_or_init_config_loses_apostrophe_vault_on_restart() {
    let tmp = std::env::temp_dir().join(format!(
        "zettel_repro_quote_restart_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    let vault_with_quote = tmp.join("O'Connor Notes");
    let cfg_path = tmp.join("config.toml");
    fs::create_dir_all(&tmp).unwrap();

    std::env::set_var("ZETTEL_CONFIG_PATH", &cfg_path);
    std::env::set_var("ZETTEL_VAULT_DIR", &vault_with_quote);

    // 首次启动初始化写入 config.toml
    let (first_cfg, is_first) = load_or_init_config();
    assert!(is_first);
    assert_eq!(first_cfg.vault_path(), vault_with_quote);
    assert!(cfg_path.exists());

    // 二次启动读取磁盘上的 config.toml，必须仍指向用户的 O'Connor Notes 目录
    std::env::remove_var("ZETTEL_VAULT_DIR");
    let (reloaded_cfg, is_first_again) = load_or_init_config();
    assert!(!is_first_again);
    assert_eq!(
        reloaded_cfg.vault_path(),
        vault_with_quote,
        "Restarting ZettelQuick must load the user's vault '{}', not fall back due to invalid TOML on disk",
        vault_with_quote.display()
    );

    std::env::remove_var("ZETTEL_CONFIG_PATH");
    let _ = fs::remove_dir_all(&tmp);
}
