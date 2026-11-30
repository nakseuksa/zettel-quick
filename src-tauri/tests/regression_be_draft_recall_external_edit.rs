use std::fs;
use std::path::PathBuf;
use zettel_quick_lib::config::AppConfig;
use zettel_quick_lib::draft::DraftSession;
use zettel_quick_lib::writer::{archive_session, ArchiveOutcome};

#[test]
fn repro_recall_last_silently_overwrites_external_obsidian_edits() {
    let tmp = std::env::temp_dir().join(format!(
        "zettel_repro_ext_edit_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = tmp.to_string_lossy().into_owned();
    let mut session = DraftSession::new(tmp.join("draft.json"));

    // 1. ZettelQuick 归档首版卡片
    let res1 = archive_session(&cfg, &mut session, "卡片标题\n初始一句话".to_string(), 0).unwrap();
    let file_path = match res1 {
        ArchiveOutcome::Saved { file_path, .. } => PathBuf::from(file_path),
        other => panic!("expected Saved, got {other:?}"),
    };

    // 2. 模拟用户在 Obsidian 中打开并扩写该卡片（写入关键长内容）
    let mut disk_content = fs::read_to_string(&file_path).unwrap();
    disk_content.push_str("\n## Obsidian 扩写段落\n这是用户在外部编辑器补充的重要内容，绝不可静默丢失。\n");
    fs::write(&file_path, &disk_content).unwrap();

    // 3. 用户回到 ZettelQuick 按 Alt+Up 唤回并保存更新
    if let Ok(recalled) = session.begin_recall_last() {
        let updated_body = format!("{} #补充", recalled.raw_body);
        let res2 = archive_session(&cfg, &mut session, updated_body, recalled.target_index);
        if let Ok(ArchiveOutcome::Saved { file_path: saved_path, .. }) = res2 {
            let final_disk = fs::read_to_string(&saved_path).unwrap_or_default();
            let _ = fs::remove_dir_all(&tmp);
            assert!(
                final_disk.contains("Obsidian 扩写段落"),
                "Recall-last + archive silently overwrote and destroyed external Obsidian edits on disk! Final file contents:\n{final_disk}"
            );
            return;
        }
    }

    let _ = fs::remove_dir_all(&tmp);
}
