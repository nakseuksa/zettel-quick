use zettel_quick_lib::config::parse_config_str;

#[test]
fn repro_utf8_bom_disables_windows_path_preprocessor_on_first_key() {
    // 场景 1: Windows Notepad / PowerShell 5.1 保存带 UTF-8 BOM (\u{feff}) 的 config.toml，
    // 首行出现双引号单反斜杠路径时，preprocess_toml_windows_paths 将 expect_key 误置为 false，
    // 导致 \t 与 \n 被 TOML 静默解析为 ASCII 控制字符 0x09 (TAB) 与 0x0A (LF)
    let raw_bom_ctrl = "\u{feff}vault_dir = \"C:\\test\\new\"\n";
    let cfg = parse_config_str(raw_bom_ctrl).expect("BOM config with \\t/\\n should parse");
    assert!(
        !cfg.vault_dir.contains('\t') && !cfg.vault_dir.contains('\n'),
        "UTF-8 BOM before first key bypassed Windows path preprocessor and corrupted vault_dir into control chars (bytes={:?}, str={:?})",
        cfg.vault_dir.as_bytes(),
        cfg.vault_dir
    );
    assert_eq!(cfg.vault_dir, r"C:\test\new");

    // 场景 2: 首行路径包含 \0 (如 C:\00-Vault) 时直接解析失败
    let raw_bom_zero = "\u{feff}vault_dir = \"C:\\00-Vault\"\n";
    let parsed_zero = parse_config_str(raw_bom_zero);
    assert!(
        parsed_zero.is_ok(),
        "UTF-8 BOM before first key bypassed Windows path preprocessor and caused parse error on \\0: {:?}",
        parsed_zero.err()
    );
}
