use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use zettel_quick_lib::config::parse_config_str;
use zettel_quick_lib::draft::DraftSession;
use zettel_quick_lib::writer::archive_session;

#[test]
fn repro_invalid_id_format_panics_archive_session_instead_of_error_or_fallback() {
    let tmp = std::env::temp_dir().join(format!(
        "zettel_repro_id_panic_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    // 用户在热重载编辑 config.toml 途中保存了未闭合/非法 strftime 格式 "%Y%m%d%"
    let cfg_raw = format!(
        r#"
vault_dir = '{}'

[naming]
id_format = "%Y%m%d%"
"#,
        tmp.to_string_lossy().replace('\'', "''")
    );
    let cfg = parse_config_str(&cfg_raw).expect("parse_config_str accepts invalid id_format");
    let mut session = DraftSession::new(tmp.join("draft.json"));

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        archive_session(&cfg, &mut session, "测试卡片内容".to_string(), 0)
    }));

    let _ = fs::remove_dir_all(&tmp);

    assert!(
        outcome.is_ok(),
        "archive_session PANICKED on invalid naming.id_format='%Y%m%d%' (in release profile panic='abort' crashes the entire app!)"
    );
}
