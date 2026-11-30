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
fn repro_yaml_frontmatter_parsing_defects() {
    let vault = unique_temp_dir("yaml_fm");
    fs::create_dir_all(&vault).unwrap();

    // 1. Multiline YAML flow arrays
    fs::write(
        vault.join("card_flow.md"),
        "---\naliases: [\n  \"原子笔记原则\"\n]\ntags: [\n  \"知识管理\",\n  \"卡片盒\"\n]\n---\n正文\n",
    )
    .unwrap();

    // 2. Nested YAML map & multiline block scalar overwriting top-level title / polluting tags
    fs::write(
        vault.join("card_nested.md"),
        "---\ntitle: \"卡片主标题\"\nsource:\n  title: \"外部引用副标题\"\n  tags:\n    - \"polluted_source_tag\"\n---\n正文\n",
    )
    .unwrap();

    // 3. Inline YAML comments, quoted commas, and single-quote escapes
    fs::write(
        vault.join("card_comments.md"),
        "---\ntitle: \"干净标题\" # 行内注释\ntags: # 标签说明\n  - \"真实标签\"\naliases: [\"Smith, John\", 'It''s Zettelkasten']\n---\n正文\n",
    )
    .unwrap();

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();

    let indexer = VaultIndexer::new();
    indexer.rebuild_and_watch(&cfg);

    let all_cards = indexer.search_cards("", 20);
    let all_tags = indexer.search_tags("", 30);

    let _ = fs::remove_dir_all(&vault);

    let mut failures = Vec::new();

    let flow_card = all_cards.iter().find(|c| c.stem == "card_flow");
    if flow_card.map(|c| c.display_title.as_str()) != Some("原子笔记原则") {
        failures.push(format!(
            "Flow array alias corrupted: expected '原子笔记原则', got {flow_card:?}"
        ));
    }
    if !all_tags.iter().any(|t| t.tag == "知识管理") || all_tags.iter().any(|t| t.tag == "[") {
        failures.push(format!(
            "Multiline flow array tags corrupted (expected '知识管理', no '['): got {all_tags:?}"
        ));
    }

    let nested_card = all_cards.iter().find(|c| c.stem == "card_nested");
    if nested_card.map(|c| c.display_title.as_str()) != Some("卡片主标题") {
        failures.push(format!(
            "Nested YAML 'source.title' overwrote top-level 'title': got {nested_card:?}"
        ));
    }
    if all_tags.iter().any(|t| t.tag == "polluted_source_tag") {
        failures.push(format!(
            "Nested YAML 'source.tags' leaked into top-level tags: got {all_tags:?}"
        ));
    }

    let comment_card = all_cards.iter().find(|c| c.stem == "card_comments");
    if comment_card.map(|c| c.display_title.as_str()) != Some("Smith, John") {
        failures.push(format!(
            "Quoted comma in inline YAML aliases corrupted: expected 'Smith, John', got {comment_card:?}"
        ));
    }
    if !all_tags.iter().any(|t| t.tag == "真实标签")
        || all_tags.iter().any(|t| t.tag == "标签说明")
    {
        failures.push(format!(
            "Inline YAML comment broke multiline tags list: got {all_tags:?}"
        ));
    }

    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
