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
fn repro_markdown_heading_fence_and_bom_bugs() {
    let vault = unique_temp_dir("md_fence_bom");
    fs::create_dir_all(&vault).unwrap();

    // 1. Fenced code block before real H1 heading
    fs::write(
        vault.join("code_then_h1.md"),
        "```bash\n# install dependencies\nnpm install\n```\n# 真正的卡片标题\n",
    )
    .unwrap();

    // 2. UTF-8 BOM before H1 heading (no frontmatter)
    fs::write(
        vault.join("bom_h1.md"),
        "\u{feff}# BOM 标题\n正文内容\n",
    )
    .unwrap();

    // 3. Single-line triple-backtick inline code span before inline tag
    fs::write(
        vault.join("inline_triple_ticks.md"),
        "```npm test``` 用于运行测试\n\n后续标签 #核心测试\n",
    )
    .unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();

    let indexer = VaultIndexer::new();
    indexer.rebuild_and_watch(&cfg);

    let all_cards = indexer.search_cards("", 20);
    let all_tags = indexer.search_tags("", 20);

    let _ = fs::remove_dir_all(&vault);

    let mut failures = Vec::new();

    let code_card = all_cards.iter().find(|c| c.stem == "code_then_h1");
    if code_card.map(|c| c.display_title.as_str()) != Some("真正的卡片标题") {
        failures.push(format!(
            "Code block comment extracted as H1 display_title: got {code_card:?}"
        ));
    }

    let bom_card = all_cards.iter().find(|c| c.stem == "bom_h1");
    if bom_card.map(|c| c.display_title.as_str()) != Some("BOM 标题") {
        failures.push(format!(
            "UTF-8 BOM prevented H1 heading extraction: got {bom_card:?}"
        ));
    }

    if !all_tags.iter().any(|t| t.tag == "核心测试") {
        failures.push(format!(
            "Single-line triple-backtick code span permanently enabled in_fence and dropped '#核心测试': got {all_tags:?}"
        ));
    }

    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
