use std::fs;
use zettel_quick_lib::config::load_or_init_config;

#[test]
fn repro_empty_vault_dir_in_existing_config_wipes_user_settings() {
    let tmp = std::env::temp_dir().join(format!(
        "zettel_repro_empty_vault_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let cfg_path = tmp.join("config.toml");
    let chosen_vault = tmp.join("NewVault");

    // 用户已有完整自定义配置，仅将 vault_dir 置空以重新选择知识库目录
    let existing_config = r#"
vault_dir = ""

targets = [
  { name = "自定义收件箱", path = "CustomInbox" },
  { name = "项目笔记", path = "Projects/Active" },
]

[hotkey]
toggle = "Ctrl+Shift+Space"

[frontmatter]
extra_tags = ["custom-tag"]

[ui]
width = 880
height = 520
"#;
    fs::write(&cfg_path, existing_config).unwrap();

    std::env::set_var("ZETTEL_CONFIG_PATH", &cfg_path);
    std::env::set_var("ZETTEL_VAULT_DIR", &chosen_vault);

    let (cfg, _is_first) = load_or_init_config();

    std::env::remove_var("ZETTEL_CONFIG_PATH");
    std::env::remove_var("ZETTEL_VAULT_DIR");

    assert_eq!(cfg.vault_path(), chosen_vault);
    assert_eq!(
        cfg.hotkey.toggle,
        "Ctrl+Shift+Space",
        "Existing user hotkey configuration was wiped when re-selecting vault_dir!"
    );
    assert_eq!(
        cfg.targets[0].name,
        "自定义收件箱",
        "Existing user targets configuration was wiped when re-selecting vault_dir!"
    );
    assert_eq!(cfg.ui.width, 880, "Existing UI width was wiped!");
    assert_eq!(
        cfg.frontmatter.extra_tags,
        vec!["custom-tag".to_string()],
        "Existing frontmatter.extra_tags was wiped!"
    );

    let _ = fs::remove_dir_all(&tmp);
}
