use std::fs;
use zettel_quick_lib::config::{load_or_init_config, parse_config_str};

struct EnvCleanup;
impl Drop for EnvCleanup {
    fn drop(&mut self) {
        std::env::remove_var("ZETTEL_CONFIG_PATH");
        std::env::remove_var("ZETTEL_VAULT_DIR");
    }
}

#[test]
fn repro_postfix_patch_vault_dir_breaks_on_trailing_backslash_in_inline_targets() {
    let tmp = std::env::temp_dir().join(format!(
        "zettel_repro_postfix_cfg_patch_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let cfg_path = tmp.join("config.toml");
    let chosen_vault = tmp.join("ChosenVault");

    // User has a Windows trailing backslash inside double-quoted `path` in inline table
    // (explicitly supported by preprocess_toml_windows_paths) and `vault_dir = ""` below it.
    let existing = r#"
targets = [{ name = "收件箱", path = "00-Inbox\" }]
vault_dir = ""

[hotkey]
toggle = "Ctrl+Shift+Space"
"#;
    let pre_parsed = parse_config_str(existing).expect("initial config must parse cleanly");
    assert_eq!(pre_parsed.vault_dir, "");
    assert_eq!(pre_parsed.targets[0].path, "00-Inbox");

    fs::write(&cfg_path, existing).unwrap();
    let _cleanup = EnvCleanup;
    std::env::set_var("ZETTEL_CONFIG_PATH", &cfg_path);
    std::env::set_var("ZETTEL_VAULT_DIR", &chosen_vault);

    let (cfg, _) = load_or_init_config();
    assert_eq!(cfg.vault_path(), chosen_vault);

    let written = fs::read_to_string(&cfg_path).unwrap();
    let reparsed = parse_config_str(&written);
    let _ = fs::remove_dir_all(&tmp);

    assert!(
        reparsed.is_ok(),
        "patch_vault_dir_in_toml produced unparseable config.toml (duplicate vault_dir because trailing backslash broke bracket_depth)! err={:?}\n--- written config.toml ---\n{}",
        reparsed.err(),
        written
    );
}
