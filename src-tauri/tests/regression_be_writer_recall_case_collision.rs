use std::fs;
use std::path::PathBuf;
use zettel_quick_lib::config::AppConfig;
use zettel_quick_lib::draft::DraftSession;
use zettel_quick_lib::writer::{archive_session, ArchiveOutcome};

#[test]
fn repro_recall_case_only_title_edit_creates_bogus_collision_suffix_on_windows() {
    let tmp = std::env::temp_dir().join(format!(
        "zettel_repro_case_collision_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = tmp.to_string_lossy().into_owned();
    let mut session = DraftSession::new(tmp.join("draft.json"));

    // 1. 首次归档小写标题卡片
    let res1 = archive_session(&cfg, &mut session, "hello world\n第一版正文".to_string(), 0)
        .expect("initial archive must succeed");
    let (id_part, first_path) = match res1 {
        ArchiveOutcome::Saved { file_path, filename, .. } => {
            assert!(filename.ends_with("-hello world.md"));
            (session.last_archived.as_ref().unwrap().id.clone(), PathBuf::from(file_path))
        }
        other => panic!("expected Saved, got {other:?}"),
    };
    assert!(first_path.exists());

    // 2. Alt+Up 唤回原卡，仅修正首行标题大小写 ("hello world" -> "Hello World")
    session.begin_recall_last().expect("recall must succeed");
    let res2 = archive_session(&cfg, &mut session, "Hello World\n第一版正文".to_string(), 0)
        .expect("recall archive must succeed");

    let expected_filename = format!("{id_part}-Hello World.md");
    match res2 {
        ArchiveOutcome::Saved { filename, file_path, .. } => {
            let _ = fs::remove_dir_all(&tmp);
            assert_eq!(
                filename, expected_filename,
                "Case-only title update during recall falsely collided with itself on Windows and appended suffix: got '{filename}' ('{file_path}'), expected '{expected_filename}'"
            );
        }
        other => {
            let _ = fs::remove_dir_all(&tmp);
            panic!("expected Saved, got {other:?}");
        }
    }
}
