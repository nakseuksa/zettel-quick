use zettel_quick_lib::writer::{extract_inline_tags, extract_slug};

#[test]
fn repro_double_backtick_inline_code_leaks_fake_tag() {
    let body = "使用双反引号包裹内联代码 `` `foo` #not_a_tag `` 应当被忽略，仅保留 #real_tag";
    let tags = extract_inline_tags(body);
    assert_eq!(
        tags,
        vec!["real_tag".to_string()],
        "Double-backtick inline code span ``...`` broke toggle state and leaked #not_a_tag into YAML tags: {tags:?}"
    );
}

#[test]
fn repro_nested_or_mixed_code_fence_leaks_tags_and_corrupts_slug() {
    let body = concat!(
        "````markdown\n",
        "```bash\n",
        "#fake_tag_in_nested_fence\n",
        "echo hello\n",
        "```\n",
        "````\n",
        "真正的卡片标题 #real_tag\n"
    );
    let tags = extract_inline_tags(body);
    let slug = extract_slug(body, 40);

    assert_eq!(
        tags,
        vec!["real_tag".to_string()],
        "Inner ``` inside ```` fence prematurely exited code block and leaked #fake_tag_in_nested_fence: {tags:?}"
    );
    assert_eq!(
        slug, "真正的卡片标题",
        "Inner ``` inside ```` fence caused extract_slug to pick a line from inside the code block: '{slug}'"
    );
}

#[test]
fn repro_tilde_inside_backtick_fence_breaks_code_block_protection() {
    let body = concat!(
        "```text\n",
        "~~~\n",
        "internal code line #fake_tag\n",
        "```\n",
        "Real Heading\n"
    );
    let tags = extract_inline_tags(body);
    let slug = extract_slug(body, 40);

    assert!(
        tags.is_empty(),
        "A '~~~' line inside a '```' code fence prematurely ended code block and leaked #fake_tag: {tags:?}"
    );
    assert_eq!(
        slug, "Real Heading",
        "A '~~~' line inside a '```' code fence caused extract_slug to pick internal code line: '{slug}'"
    );
}
