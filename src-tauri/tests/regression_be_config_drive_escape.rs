use std::path::PathBuf;
use zettel_quick_lib::config::parse_config_str;

#[test]
fn repro_absolute_or_drive_prefixed_subpath_escapes_vault_dir() {
    let raw = r#"
vault_dir = 'C:\Users\demo\Vault'
attachments_dir = 'D:\OutsideAttachments'

targets = [
  { name = "跨盘逃逸", path = 'D:\SecretOutside\Inbox' },
  { name = "同盘根逃逸", path = 'C:\OtherFolder\Inbox' },
]
"#;
    let cfg = parse_config_str(raw).expect("config should parse");
    let vault_root = PathBuf::from(r"C:\Users\demo\Vault");

    let (_, target0) = cfg.resolve_target_dir(0);
    let (_, target1) = cfg.resolve_target_dir(1);
    let attach = cfg.resolve_attachments_dir();

    let mut violations = Vec::new();
    if !target0.starts_with(&vault_root) {
        violations.push(format!(
            "target[0] ('{}') escaped vault_dir '{}'",
            target0.display(),
            vault_root.display()
        ));
    }
    if !target1.starts_with(&vault_root) {
        violations.push(format!(
            "target[1] ('{}') escaped vault_dir '{}'",
            target1.display(),
            vault_root.display()
        ));
    }
    if !attach.starts_with(&vault_root) {
        violations.push(format!(
            "attachments_dir ('{}') escaped vault_dir '{}'",
            attach.display(),
            vault_root.display()
        ));
    }

    assert!(
        violations.is_empty(),
        "Drive-prefixed relative subpaths escaped vault_dir:\n  - {}",
        violations.join("\n  - ")
    );
}
