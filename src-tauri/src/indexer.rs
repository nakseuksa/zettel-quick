use crate::config::AppConfig;
use crate::writer::{extract_inline_tags, split_leading_frontmatter};
use notify::{Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as NucleoConfig, Matcher, Utf32Str};
use parking_lot::RwLock;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Instant, UNIX_EPOCH};

const MAX_HEADER_SCAN_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
struct IndexedCard {
    stem: String,
    rel_path: String,
    display_title: String,
    aliases: Vec<String>,
    tags: Vec<String>,
    mtime_secs: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CardSuggestion {
    pub stem: String,
    pub display_title: String,
    pub rel_path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TagSuggestion {
    pub tag: String,
    pub count: usize,
}

#[derive(Default)]
struct IndexStore {
    active_generation: u64,
    vault_root: PathBuf,
    ignore_dirs: HashSet<String>,
    extra_tags: Vec<String>,
    cards: HashMap<PathBuf, IndexedCard>,
    tag_counts: HashMap<String, usize>,
    /// 记录当前重建扫描期间并发发生的单文件增删改，合入扫描快照时叠加覆盖，防止并发写卡被抹除
    in_flight_ops: HashMap<PathBuf, Option<IndexedCard>>,
}

pub struct VaultIndexer {
    store: Arc<RwLock<IndexStore>>,
    watcher: RwLock<Option<RecommendedWatcher>>,
    generation: Arc<AtomicU64>,
}

impl VaultIndexer {
    pub fn new() -> Self {
        Self {
            store: Arc::new(RwLock::new(IndexStore::default())),
            watcher: RwLock::new(None),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    /// 根据当前配置全量扫描知识库并启动实时文件增量监听
    pub fn rebuild_and_watch(&self, cfg: &AppConfig) {
        let start_ts = Instant::now();
        let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let vault_root = normalize_vault_root(&cfg.vault_path());
        let ignore_dirs: HashSet<String> = cfg
            .ignore_dirs
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let extra_tags: Vec<String> = cfg
            .frontmatter
            .extra_tags
            .iter()
            .map(|t| t.trim().trim_start_matches('#').to_string())
            .filter(|t| !t.is_empty())
            .collect();

        {
            let mut guard = self.store.write();
            if self.generation.load(Ordering::SeqCst) != my_gen {
                return;
            }
            let vault_changed = guard.vault_root != vault_root;
            guard.active_generation = my_gen;
            guard.vault_root = vault_root.clone();
            guard.ignore_dirs = ignore_dirs.clone();
            guard.extra_tags = extra_tags;
            guard.in_flight_ops.clear();
            if vault_changed {
                guard.cards.clear();
                guard.tag_counts.clear();
            }
        }

        let mut cards = HashMap::new();
        if !vault_root.as_os_str().is_empty() && vault_root.exists() {
            scan_dir_recursive_with_gen(
                &vault_root,
                &vault_root,
                &ignore_dirs,
                &mut cards,
                Some((&self.generation, my_gen)),
            );
        } else {
            crate::log_warn!(
                "INDEXER",
                "Vault directory '{}' does not exist during full scan",
                vault_root.display()
            );
        }

        if self.generation.load(Ordering::SeqCst) != my_gen {
            return;
        }

        let (card_count, tag_count) = {
            let mut guard = self.store.write();
            if self.generation.load(Ordering::SeqCst) != my_gen || guard.active_generation != my_gen
            {
                return;
            }
            for (path, op) in guard.in_flight_ops.drain() {
                match op {
                    Some(card) => {
                        upsert_entry_by_path(&mut cards, path, card);
                    }
                    None => {
                        remove_entry_by_path(&mut cards, &path);
                    }
                }
            }
            guard.cards = cards;
            recompute_tag_counts(&mut guard);
            (guard.cards.len(), guard.tag_counts.len())
        };

        crate::log_info!(
            "INDEXER",
            "Full index rebuild complete: vault='{}', cards={card_count}, tags={tag_count} ({:.2}ms)",
            vault_root.display(),
            start_ts.elapsed().as_secs_f64() * 1000.0
        );

        self.start_watcher(&vault_root, my_gen);
    }

    fn start_watcher(&self, vault_root: &Path, my_gen: u64) {
        // 先释放旧的 watcher（仅当本代次仍为最新时）
        {
            let mut w_guard = self.watcher.write();
            if self.generation.load(Ordering::SeqCst) != my_gen {
                return;
            }
            *w_guard = None;
        }
        if vault_root.as_os_str().is_empty() || !vault_root.exists() {
            return;
        }

        let store_ref = Arc::clone(&self.store);
        let gen_ref = Arc::clone(&self.generation);
        let watcher_res = RecommendedWatcher::new(
            move |res: Result<Event, notify::Error>| match res {
                Ok(event) => match event.kind {
                    EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) => {
                        if gen_ref.load(Ordering::SeqCst) != my_gen {
                            return;
                        }
                        let mut guard = store_ref.write();
                        if gen_ref.load(Ordering::SeqCst) != my_gen
                            || guard.active_generation != my_gen
                        {
                            return;
                        }
                        let mut changed = false;
                        for path in &event.paths {
                            let norm_path = normalize_vault_root(path);
                            if should_ignore_path(&guard.vault_root, &norm_path, &guard.ignore_dirs)
                            {
                                continue;
                            }
                            if is_markdown_file(&norm_path) {
                                if norm_path.exists() {
                                    if let Some(card) = parse_card_file(&guard.vault_root, &norm_path)
                                    {
                                        crate::log_debug!(
                                            "INDEXER",
                                            "Watcher upserted card '{}'",
                                            card.rel_path
                                        );
                                        upsert_entry_by_path(&mut guard.cards, norm_path, card);
                                        changed = true;
                                    }
                                } else if remove_entry_by_path(&mut guard.cards, &norm_path) {
                                    crate::log_debug!(
                                        "INDEXER",
                                        "Watcher removed deleted card '{}'",
                                        norm_path.display()
                                    );
                                    changed = true;
                                }
                            } else if !norm_path.exists() {
                                // 目录被删除或改名时清理该前缀下的所有已索引卡片
                                let before = guard.cards.len();
                                guard
                                    .cards
                                    .retain(|k, _| !path_has_prefix(k, &norm_path));
                                let removed = before.saturating_sub(guard.cards.len());
                                if removed > 0 {
                                    crate::log_debug!(
                                        "INDEXER",
                                        "Watcher pruned {removed} cards under removed dir '{}'",
                                        norm_path.display()
                                    );
                                    changed = true;
                                }
                            } else if norm_path.is_dir() {
                                // 目录重命名（含仅改大小写）或外部目录移入时，先清理旧大小写前缀，再递归扫描全部 Markdown 卡片并合入索引
                                let mut added_cards = HashMap::new();
                                scan_dir_recursive(
                                    &guard.vault_root,
                                    &norm_path,
                                    &guard.ignore_dirs,
                                    &mut added_cards,
                                );
                                let before = guard.cards.len();
                                guard
                                    .cards
                                    .retain(|k, _| !path_has_prefix(k, &norm_path));
                                let removed = before.saturating_sub(guard.cards.len());
                                if removed > 0 || !added_cards.is_empty() {
                                    crate::log_debug!(
                                        "INDEXER",
                                        "Watcher indexed {} cards (pruned {removed} previous) under directory '{}'",
                                        added_cards.len(),
                                        norm_path.display()
                                    );
                                    guard.cards.extend(added_cards);
                                    changed = true;
                                }
                            }
                        }
                        if changed {
                            recompute_tag_counts(&mut guard);
                        }
                    }
                    _ => {}
                },
                Err(err) => {
                    crate::log_warn!("INDEXER", "Filesystem watcher event error: {err}");
                }
            },
            NotifyConfig::default(),
        );

        match watcher_res {
            Ok(mut w) => match w.watch(vault_root, RecursiveMode::Recursive) {
                Ok(_) => {
                    let mut w_guard = self.watcher.write();
                    if self.generation.load(Ordering::SeqCst) != my_gen {
                        return;
                    }
                    crate::log_info!(
                        "INDEXER",
                        "Started recursive filesystem watcher on '{}'",
                        vault_root.display()
                    );
                    *w_guard = Some(w);
                }
                Err(e) => {
                    crate::log_error!(
                        "INDEXER",
                        "Failed watching vault directory '{}': {e}",
                        vault_root.display()
                    );
                }
            },
            Err(e) => {
                crate::log_error!("INDEXER", "Failed creating RecommendedWatcher: {e}");
            }
        }
    }

    /// 供归档写入后立即同步单文件索引，做到 0ms 立即可搜
    pub fn upsert_single_file(&self, path: &Path) {
        let norm_path = normalize_vault_root(path);
        let mut guard = self.store.write();
        if should_ignore_path(&guard.vault_root, &norm_path, &guard.ignore_dirs) {
            return;
        }
        if norm_path.exists() && is_markdown_file(&norm_path) {
            if let Some(card) = parse_card_file(&guard.vault_root, &norm_path) {
                upsert_entry_by_path(&mut guard.in_flight_ops, norm_path.clone(), Some(card.clone()));
                upsert_entry_by_path(&mut guard.cards, norm_path, card);
                recompute_tag_counts(&mut guard);
            }
        }
    }

    pub fn remove_single_file(&self, path: &Path) {
        let norm_path = normalize_vault_root(path);
        let mut guard = self.store.write();
        upsert_entry_by_path(&mut guard.in_flight_ops, norm_path.clone(), None);
        if remove_entry_by_path(&mut guard.cards, &norm_path) {
            recompute_tag_counts(&mut guard);
        }
    }

    /// 模糊搜索全库卡片（输入为空时按最近修改时间倒序返回最近卡片）
    pub fn search_cards(&self, query: &str, limit: usize) -> Vec<CardSuggestion> {
        let max_items = limit.clamp(1, 30);
        let guard = self.store.read();
        let q = query.trim();

        if q.is_empty() {
            let mut recent: Vec<&IndexedCard> = guard.cards.values().collect();
            recent.sort_by(|a, b| b.mtime_secs.cmp(&a.mtime_secs).then_with(|| a.stem.cmp(&b.stem)));
            return recent
                .into_iter()
                .take(max_items)
                .map(|c| CardSuggestion {
                    stem: c.stem.clone(),
                    display_title: c.display_title.clone(),
                    rel_path: c.rel_path.clone(),
                })
                .collect();
        }

        let mut matcher = Matcher::new(NucleoConfig::DEFAULT);
        let pattern = Pattern::new(q, CaseMatching::Smart, Normalization::Smart, AtomKind::Fuzzy);
        let mut buf = Vec::new();
        let mut scored: Vec<(u32, u64, &IndexedCard)> = Vec::new();

        for card in guard.cards.values() {
            buf.clear();
            let title_score = pattern
                .score(Utf32Str::new(&card.display_title, &mut buf), &mut matcher)
                .map(|s| s.saturating_add(15));

            buf.clear();
            let stem_score = pattern.score(Utf32Str::new(&card.stem, &mut buf), &mut matcher);

            let alias_score = card
                .aliases
                .iter()
                .filter_map(|alias| {
                    buf.clear();
                    pattern
                        .score(Utf32Str::new(alias, &mut buf), &mut matcher)
                        .map(|s| s.saturating_add(10))
                })
                .max();

            if let Some(best) = [title_score, stem_score, alias_score]
                .into_iter()
                .flatten()
                .max()
            {
                scored.push((best, card.mtime_secs, card));
            }
        }

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.stem.cmp(&b.2.stem))
        });

        scored
            .into_iter()
            .take(max_items)
            .map(|(_, _, c)| CardSuggestion {
                stem: c.stem.clone(),
                display_title: c.display_title.clone(),
                rel_path: c.rel_path.clone(),
            })
            .collect()
    }

    /// 模糊搜索全库 #标签（输入为空时按使用频次倒序返回高频标签）
    pub fn search_tags(&self, query: &str, limit: usize) -> Vec<TagSuggestion> {
        let max_items = limit.clamp(1, 30);
        let guard = self.store.read();
        let q = query.trim().trim_start_matches('#');

        if q.is_empty() {
            let mut list: Vec<(&String, &usize)> = guard.tag_counts.iter().collect();
            list.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            return list
                .into_iter()
                .take(max_items)
                .map(|(tag, &count)| TagSuggestion {
                    tag: tag.clone(),
                    count,
                })
                .collect();
        }

        let mut matcher = Matcher::new(NucleoConfig::DEFAULT);
        let pattern = Pattern::new(q, CaseMatching::Smart, Normalization::Smart, AtomKind::Fuzzy);
        let mut buf = Vec::new();
        let mut scored: Vec<(u32, usize, &String)> = Vec::new();

        for (tag, &count) in &guard.tag_counts {
            buf.clear();
            if let Some(score) = pattern.score(Utf32Str::new(tag, &mut buf), &mut matcher) {
                scored.push((score, count, tag));
            }
        }

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(b.2))
        });

        scored
            .into_iter()
            .take(max_items)
            .map(|(_, count, tag)| TagSuggestion {
                tag: tag.clone(),
                count,
            })
            .collect()
    }
}

fn recompute_tag_counts(store: &mut IndexStore) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for extra in &store.extra_tags {
        counts.entry(extra.clone()).or_insert(0);
    }
    for card in store.cards.values() {
        for tag in &card.tags {
            *counts.entry(tag.clone()).or_insert(0) += 1;
        }
    }
    store.tag_counts = counts;
}

fn strip_windows_verbatim_prefix(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = p.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    p
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

/// 统一规范化 vault_root 与所有入库路径：绝对化 + 消除 `.`/`..` + 规范化现有祖先 + 剥离 Windows `\\?\` 前缀
fn normalize_vault_root(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return PathBuf::new();
    }

    let abs = if path.is_relative() {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    } else {
        path.to_path_buf()
    };

    if let Ok(canon) = fs::canonicalize(&abs) {
        return strip_windows_verbatim_prefix(canon);
    }

    let lexical = lexical_normalize(&abs);
    let mut existing = lexical.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }

    let mut base = if existing.exists() {
        fs::canonicalize(existing)
            .map(strip_windows_verbatim_prefix)
            .unwrap_or_else(|_| existing.to_path_buf())
    } else {
        return lexical;
    };

    for comp in tail.into_iter().rev() {
        base.push(comp);
    }
    base
}

fn strip_vault_prefix(path: &Path, vault_root: &Path) -> Option<PathBuf> {
    if let Ok(rel) = path.strip_prefix(vault_root) {
        return Some(rel.to_path_buf());
    }
    #[cfg(windows)]
    {
        let mut p_comps = path.components();
        let mut v_comps = vault_root.components();
        for vc in &mut v_comps {
            let pc = p_comps.next()?;
            let ps = pc.as_os_str().to_string_lossy();
            let vs = vc.as_os_str().to_string_lossy();
            if !ps.eq_ignore_ascii_case(&vs) {
                return None;
            }
        }
        let mut rel = PathBuf::new();
        for pc in p_comps {
            rel.push(pc.as_os_str());
        }
        return Some(rel);
    }
    #[cfg(not(windows))]
    None
}

fn path_has_prefix(path: &Path, prefix: &Path) -> bool {
    if path.starts_with(prefix) {
        return true;
    }
    #[cfg(windows)]
    {
        strip_vault_prefix(path, prefix).is_some()
    }
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
fn paths_eq_case_aware(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

fn remove_entry_by_path<V>(map: &mut HashMap<PathBuf, V>, path: &Path) -> bool {
    if map.remove(path).is_some() {
        return true;
    }
    #[cfg(windows)]
    {
        let before = map.len();
        map.retain(|k, _| !paths_eq_case_aware(k, path));
        return map.len() < before;
    }
    #[cfg(not(windows))]
    false
}

fn upsert_entry_by_path<V>(map: &mut HashMap<PathBuf, V>, path: PathBuf, val: V) {
    #[cfg(windows)]
    if !map.contains_key(&path) {
        map.retain(|k, _| !paths_eq_case_aware(k, &path));
    }
    map.insert(path, val);
}

fn is_markdown_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

fn should_ignore_path(vault_root: &Path, path: &Path, ignore_dirs: &HashSet<String>) -> bool {
    let rel = if vault_root.as_os_str().is_empty() {
        path.to_path_buf()
    } else if let Some(rel) = strip_vault_prefix(path, vault_root) {
        rel
    } else {
        path.to_path_buf()
    };
    for comp in rel.components() {
        let name = comp.as_os_str().to_string_lossy();
        if name.starts_with('.') && name.len() > 1 {
            return true;
        }
        if ignore_dirs.contains(&name.to_ascii_lowercase()) {
            return true;
        }
    }
    false
}

fn scan_dir_recursive(
    vault_root: &Path,
    dir: &Path,
    ignore_dirs: &HashSet<String>,
    out: &mut HashMap<PathBuf, IndexedCard>,
) {
    scan_dir_recursive_with_gen(vault_root, dir, ignore_dirs, out, None);
}

fn scan_dir_recursive_with_gen(
    vault_root: &Path,
    dir: &Path,
    ignore_dirs: &HashSet<String>,
    out: &mut HashMap<PathBuf, IndexedCard>,
    gen_guard: Option<(&AtomicU64, u64)>,
) {
    if let Some((gen_ref, my_gen)) = gen_guard {
        if gen_ref.load(Ordering::SeqCst) != my_gen {
            return;
        }
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if let Some((gen_ref, my_gen)) = gen_guard {
            if gen_ref.load(Ordering::SeqCst) != my_gen {
                return;
            }
        }
        let path = entry.path();
        if should_ignore_path(vault_root, &path, ignore_dirs) {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            scan_dir_recursive_with_gen(vault_root, &path, ignore_dirs, out, gen_guard);
        } else if ft.is_file() && is_markdown_file(&path) {
            if let Some(card) = parse_card_file(vault_root, &path) {
                out.insert(path, card);
            }
        }
    }
}

/// 剥离文件名前导纯数字时间戳 ID（如 `20261125112230-康威定律` -> `康威定律`）
fn strip_timestamp_prefix(stem: &str) -> &str {
    let digits = stem.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits >= 8 {
        let rest = stem[digits..].trim_start_matches(['-', '_', ' ']);
        if !rest.is_empty() {
            return rest;
        }
    }
    stem
}

#[derive(Default)]
struct ParsedFrontmatterMeta {
    title: Option<String>,
    aliases: Vec<String>,
    tags: Vec<String>,
}

/// 引号感知的 YAML 行内注释剥离（仅在引号外且前导为空白或行首时将 `#...` 视为注释）
fn strip_yaml_inline_comment(s: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut prev_ws = true;

    for (idx, ch) in s.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            prev_ws = false;
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
            prev_ws = false;
        } else {
            match ch {
                '"' => {
                    in_double = true;
                    prev_ws = false;
                }
                '\'' => {
                    in_single = true;
                    prev_ws = false;
                }
                '#' if prev_ws => {
                    return s[..idx].trim_end();
                }
                _ => {
                    prev_ws = ch.is_whitespace();
                }
            }
        }
    }
    s.trim_end()
}

/// 检查以 `[` 开头的 YAML 流式数组是否已闭合，若闭合则返回到匹配 `]` 为止的切片
fn flow_array_complete_slice(s: &str) -> Option<&str> {
    let t = s.trim();
    if !t.starts_with('[') {
        return None;
    }
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut depth: usize = 0;

    for (idx, ch) in t.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '[' => depth += 1,
                ']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(&t[..=idx]);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

fn is_block_scalar_indicator(val: &str) -> bool {
    let t = val.trim();
    let Some(first) = t.chars().next() else {
        return false;
    };
    if first != '|' && first != '>' {
        return false;
    }
    t[first.len_utf8()..]
        .chars()
        .all(|c| c == '+' || c == '-' || c.is_ascii_digit())
}

fn push_tags_from_value(meta: &mut ParsedFrontmatterMeta, val: &str) {
    let t = val.trim();
    if t.starts_with('[') && t.ends_with(']') {
        for item in parse_inline_yaml_list_or_scalar(t) {
            let clean = item.trim().trim_start_matches('#').to_string();
            if !clean.is_empty() {
                meta.tags.push(clean);
            }
        }
    } else {
        for item in parse_inline_yaml_list_or_scalar(t) {
            for sub in item.split([',', ' ']) {
                let clean = sub.trim().trim_start_matches('#').to_string();
                if !clean.is_empty() {
                    meta.tags.push(clean);
                }
            }
        }
    }
}

fn apply_yaml_key_value(meta: &mut ParsedFrontmatterMeta, key: &str, val: &str) {
    match key {
        "title" => {
            let s = unquote_yaml_scalar(val);
            if !s.is_empty() {
                meta.title = Some(s);
            }
        }
        "alias" | "aliases" => {
            meta.aliases.extend(parse_inline_yaml_list_or_scalar(val));
        }
        "tag" | "tags" => {
            push_tags_from_value(meta, val);
        }
        _ => {}
    }
}

/// 轻量高速解析 YAML Frontmatter 中的 title / aliases / tags（兼容缩进保护、块标量、多行流式 `[...]`、行内 `#` 注释与引号反转义）
fn parse_frontmatter_meta(fm: &str) -> ParsedFrontmatterMeta {
    let mut meta = ParsedFrontmatterMeta::default();
    let mut active_list_key: Option<&str> = None;
    let mut active_flow: Option<(String, String)> = None;
    let mut in_block_scalar = false;

    for raw_line in fm.lines() {
        let trimmed = raw_line.trim();

        if let Some((flow_key, mut buf)) = active_flow.take() {
            let clean_line = strip_yaml_inline_comment(trimmed);
            if !clean_line.is_empty() {
                buf.push(' ');
                buf.push_str(clean_line);
            }
            if let Some(complete) = flow_array_complete_slice(&buf) {
                apply_yaml_key_value(&mut meta, &flow_key, complete);
            } else {
                active_flow = Some((flow_key, buf));
            }
            continue;
        }

        if in_block_scalar {
            if trimmed.is_empty() || raw_line.starts_with(char::is_whitespace) {
                continue;
            }
            in_block_scalar = false;
        }

        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        if let Some(list_key) = active_list_key {
            if trimmed == "-" || trimmed.starts_with("- ") || trimmed.starts_with("-\t") {
                let item_raw = trimmed[1..].trim();
                let item_clean = strip_yaml_inline_comment(item_raw);
                let val = unquote_yaml_scalar(item_clean);
                if !val.is_empty() {
                    match list_key {
                        "aliases" => meta.aliases.push(val),
                        "tags" => {
                            let clean = val.trim_start_matches('#').to_string();
                            if !clean.is_empty() {
                                meta.tags.push(clean);
                            }
                        }
                        _ => {}
                    }
                }
                continue;
            } else if raw_line.starts_with(char::is_whitespace) {
                // 列表下缩进的非 `- ` 行属于嵌套属性或续行，不覆盖顶层状态
                continue;
            } else {
                active_list_key = None;
            }
        }

        // 仅识别零缩进（顶层）键；缩进子对象严禁覆盖顶层字段
        if raw_line.starts_with(char::is_whitespace) {
            continue;
        }

        let Some((k, v)) = trimmed.split_once(':') else {
            continue;
        };
        if k.trim().starts_with('-') {
            continue;
        }
        let key = k.trim().to_ascii_lowercase();
        let val = strip_yaml_inline_comment(v.trim()).trim();

        if is_block_scalar_indicator(val) {
            in_block_scalar = true;
            active_list_key = None;
            continue;
        }

        if val.starts_with('[') {
            if let Some(complete) = flow_array_complete_slice(val) {
                apply_yaml_key_value(&mut meta, &key, complete);
            } else {
                active_flow = Some((key, val.to_string()));
            }
            continue;
        }

        match key.as_str() {
            "title" => {
                if !val.is_empty() {
                    let s = unquote_yaml_scalar(val);
                    if !s.is_empty() {
                        meta.title = Some(s);
                    }
                }
            }
            "alias" | "aliases" => {
                if val.is_empty() {
                    active_list_key = Some("aliases");
                } else {
                    apply_yaml_key_value(&mut meta, &key, val);
                }
            }
            "tag" | "tags" => {
                if val.is_empty() {
                    active_list_key = Some("tags");
                } else {
                    apply_yaml_key_value(&mut meta, &key, val);
                }
            }
            _ => {}
        }
    }

    meta
}

fn unquote_yaml_scalar(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        let inner = &t[1..t.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        let inner = &t[1..t.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\'' && chars.peek() == Some(&'\'') {
                chars.next();
                out.push('\'');
            } else {
                out.push(c);
            }
        }
        return out;
    }
    t.to_string()
}

fn split_yaml_flow_items(inner: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for (idx, ch) in inner.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                ',' => {
                    items.push(&inner[start..idx]);
                    start = idx + 1;
                }
                _ => {}
            }
        }
    }
    items.push(&inner[start..]);
    items
}

fn parse_inline_yaml_list_or_scalar(val: &str) -> Vec<String> {
    let t = val.trim();
    if t.starts_with('[') && t.ends_with(']') {
        let inner = &t[1..t.len() - 1];
        split_yaml_flow_items(inner)
            .into_iter()
            .map(unquote_yaml_scalar)
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        let s = unquote_yaml_scalar(t);
        if s.is_empty() {
            Vec::new()
        } else {
            vec![s]
        }
    }
}

fn extract_first_h1_heading(body: &str) -> Option<String> {
    let mut fence: Option<(char, usize)> = None;

    for line in body.lines() {
        let trimmed = line.trim_start();
        if let Some((f_char, f_len)) = fence {
            let run = trimmed.chars().take_while(|&c| c == f_char).count();
            if run >= f_len && trimmed[run * f_char.len_utf8()..].trim().is_empty() {
                fence = None;
            }
            continue;
        }

        if let Some(first) = trimmed.chars().next() {
            if first == '`' || first == '~' {
                let run = trimmed.chars().take_while(|&c| c == first).count();
                if run >= 3 {
                    let info = &trimmed[run * first.len_utf8()..];
                    if first == '~' || !info.contains('`') {
                        fence = Some((first, run));
                        continue;
                    }
                }
            }
        }

        if let Some(h) = trimmed.strip_prefix("# ") {
            let h = h.trim();
            if !h.is_empty() {
                return Some(h.to_string());
            }
        }
    }
    None
}

fn read_utf8_prefix(path: &Path, max_bytes: usize) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(4096);
    file.take(max_bytes as u64).read_to_end(&mut buf).ok()?;
    match String::from_utf8(buf) {
        Ok(s) => Some(s),
        Err(e) => {
            let valid = e.utf8_error().valid_up_to();
            let bytes = e.into_bytes();
            String::from_utf8(bytes[..valid].to_vec()).ok()
        }
    }
}

fn parse_card_file(vault_root: &Path, path: &Path) -> Option<IndexedCard> {
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    let rel_path = strip_vault_prefix(path, vault_root)
        .unwrap_or_else(|| path.to_path_buf())
        .to_string_lossy()
        .replace('\\', "/");

    let mtime_secs = fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let raw_content = read_utf8_prefix(path, MAX_HEADER_SCAN_BYTES).unwrap_or_default();
    let content = raw_content.strip_prefix('\u{feff}').unwrap_or(&raw_content);
    let (fm_meta, body_raw) = if let Some((fm, rest)) = split_leading_frontmatter(content) {
        (parse_frontmatter_meta(fm), rest)
    } else {
        (ParsedFrontmatterMeta::default(), content)
    };
    let body = body_raw.strip_prefix('\u{feff}').unwrap_or(body_raw);

    let first_heading = extract_first_h1_heading(body);

    let display_title = fm_meta
        .aliases
        .first()
        .cloned()
        .or_else(|| fm_meta.title.clone())
        .or(first_heading)
        .unwrap_or_else(|| strip_timestamp_prefix(&stem).to_string());

    let mut tag_set = HashSet::new();
    let mut tags = Vec::new();
    for t in fm_meta.tags.into_iter().chain(extract_inline_tags(body)) {
        if tag_set.insert(t.clone()) {
            tags.push(t);
        }
    }

    Some(IndexedCard {
        stem,
        rel_path,
        display_title,
        aliases: fm_meta.aliases,
        tags,
        mtime_secs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexer_searches_chinese_aliases_and_tags() {
        let tmp = std::env::temp_dir().join("zettel_indexer_unit_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("00-Inbox")).unwrap();
        fs::create_dir_all(tmp.join(".obsidian")).unwrap();

        fs::write(
            tmp.join("00-Inbox/20261125100000-卢曼卡片盒原则.md"),
            "---\nid: \"20261125100000\"\ntags:\n  - \"知识管理\"\naliases:\n  - \"卢曼卡片盒原子化原则\"\n---\n正文内容 #双链笔记\n",
        )
        .unwrap();

        // .obsidian 下的文件应当被忽略
        fs::write(tmp.join(".obsidian/hidden.md"), "# 不应被索引").unwrap();

        let mut cfg = AppConfig::default();
        cfg.vault_dir = tmp.to_string_lossy().into_owned();

        let indexer = VaultIndexer::new();
        indexer.rebuild_and_watch(&cfg);

        let cards = indexer.search_cards("原子化", 8);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].stem, "20261125100000-卢曼卡片盒原则");
        assert_eq!(cards[0].display_title, "卢曼卡片盒原子化原则");

        let tags = indexer.search_tags("", 10);
        let tag_names: Vec<String> = tags.into_iter().map(|t| t.tag).collect();
        assert!(tag_names.contains(&"知识管理".to_string()));
        assert!(tag_names.contains(&"双链笔记".to_string()));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn yaml_frontmatter_handles_nested_block_flow_comments_and_quotes() {
        let fm = r#"title: "干净标题" # 行内注释
summary: |
  title: "块标量伪标题"
  tags:
    - fake_block_tag
source:
  title: "嵌套子对象标题"
  tags:
    - fake_nested_tag
tags: # 标签说明
  - "真实标签" # 列表项注释
aliases: [
  "Smith, John", # 带逗号引号
  'It''s Zettelkasten',
  'C:\vault\note'
]"#;
        let meta = parse_frontmatter_meta(fm);
        assert_eq!(meta.title.as_deref(), Some("干净标题"));
        assert_eq!(meta.tags, vec!["真实标签".to_string()]);
        assert_eq!(
            meta.aliases,
            vec![
                "Smith, John".to_string(),
                "It's Zettelkasten".to_string(),
                r"C:\vault\note".to_string(),
            ]
        );
    }

    #[test]
    fn h1_heading_skips_nested_fences_and_handles_inline_backticks() {
        let md = "````md\n```bash\n# fake inside nested fence\n```\n# still inside 4-tick fence\n````\n~~~sh\n# fake inside tilde fence\n~~~\n```npm test``` inline\n# 真实标题\n";
        assert_eq!(
            extract_first_h1_heading(md).as_deref(),
            Some("真实标题")
        );
    }

    #[test]
    fn normalize_vault_root_preserves_empty_and_normalizes_dot_segments() {
        assert_eq!(normalize_vault_root(Path::new("")), PathBuf::new());
        let p = normalize_vault_root(Path::new("."));
        assert!(p.is_absolute());
        assert!(!p.to_string_lossy().starts_with(r"\\?\"));
    }
}
