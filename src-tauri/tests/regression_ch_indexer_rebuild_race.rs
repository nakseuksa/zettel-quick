use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};
use zettel_quick_lib::config::AppConfig;
use zettel_quick_lib::indexer::VaultIndexer;

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn unique_temp_dir(prefix: &str) -> TempDirGuard {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{}", std::process::id(), nanos));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    TempDirGuard(dir)
}

#[test]
fn repro_concurrent_rebuild_clobbers_newer_vault_config() {
    let root = unique_temp_dir("zettel_repro_rebuild_clobber");
    let vault_a = root.0.join("VaultA");
    let vault_b = root.0.join("VaultB");
    fs::create_dir_all(&vault_a).unwrap();
    fs::create_dir_all(&vault_b).unwrap();

    // Populate Vault A with 1500 cards so scanning Vault A takes noticeably longer than Vault B (1 card)
    for idx in 0..1500 {
        let dir = vault_a.join(format!("sub_{}", idx / 100));
        if idx % 100 == 0 {
            fs::create_dir_all(&dir).unwrap();
        }
        fs::write(
            dir.join(format!("2026112800{:04}-OldVaultACard_{idx}.md", idx)),
            format!("---\ntags:\n  - \"TagA\"\n---\n# OldVaultACard_{idx}\n"),
        )
        .unwrap();
    }

    fs::write(
        vault_b.join("20261128120000-NewVaultBCard.md"),
        "---\ntags:\n  - \"TagB\"\naliases:\n  - \"NewVaultBCard\"\n---\n# NewVaultBCard\n",
    )
    .unwrap();

    let mut cfg_a = AppConfig::default();
    cfg_a.vault_dir = vault_a.to_string_lossy().into_owned();

    let mut cfg_b = AppConfig::default();
    cfg_b.vault_dir = vault_b.to_string_lossy().into_owned();

    // Try up to 5 rounds with varying micro-delays so the slow scan starts before the fast scan
    let mut clobbered = false;
    for delay_ms in [1u64, 3, 5, 10, 15] {
        let indexer = Arc::new(VaultIndexer::new());
        let barrier = Arc::new(Barrier::new(2));

        let idx1 = Arc::clone(&indexer);
        let b1 = Arc::clone(&barrier);
        let c1 = cfg_a.clone();
        let t_old = thread::spawn(move || {
            b1.wait();
            let t0 = Instant::now();
            idx1.rebuild_and_watch(&c1);
            t0.elapsed()
        });

        let idx2 = Arc::clone(&indexer);
        let b2 = Arc::clone(&barrier);
        let c2 = cfg_b.clone();
        let t_new = thread::spawn(move || {
            b2.wait();
            thread::sleep(Duration::from_millis(delay_ms));
            let start = Instant::now();
            idx2.rebuild_and_watch(&c2);
            (start, Instant::now())
        });

        let dur_a = t_old.join().unwrap();
        let (_b_start, _b_end) = t_new.join().unwrap();

        let b_hits = indexer.search_cards("NewVaultBCard", 10);
        let a_hits = indexer.search_cards("OldVaultACard", 10);
        eprintln!(
            "delay={delay_ms}ms, dur_a={dur_a:?}, b_hits={}, a_hits={}",
            b_hits.len(),
            a_hits.len()
        );
        if b_hits.is_empty() && !a_hits.is_empty() {
            clobbered = true;
            break;
        }
    }

    assert!(
        !clobbered,
        "Concurrent rebuild_and_watch(VaultA) finished after rebuild_and_watch(VaultB) and overwrote IndexStore with stale VaultA cards!"
    );
}

#[test]
fn repro_rebuild_wipes_out_concurrent_upsert_single_file() {
    let root = unique_temp_dir("zettel_repro_rebuild_upsert");
    let vault = root.0.join("Vault");
    fs::create_dir_all(&vault).unwrap();

    // Put 1200 files in sub_0..sub_11; we will insert new card in sub_0 AFTER sub_0 has been scanned
    // (or during the scan window). Even simpler: put 1500 cards in `00-Existing` so scan takes ~50-200ms,
    // and insert the newly archived card into `00-Existing` right after rebuild begins.
    let existing = vault.join("00-Existing");
    fs::create_dir_all(&existing).unwrap();
    for idx in 0..1500 {
        fs::write(
            existing.join(format!("2026112800{:04}-Existing_{idx}.md", idx)),
            format!("# Existing_{idx}\n"),
        )
        .unwrap();
    }

    let mut cfg = AppConfig::default();
    cfg.vault_dir = vault.to_string_lossy().into_owned();

    let mut lost = false;
    for delay_ms in [1u64, 3, 5, 10, 20] {
        let indexer = Arc::new(VaultIndexer::new());
        let barrier = Arc::new(Barrier::new(2));

        let new_card = vault.join(format!("20261128123000-ArchivedDuringRebuild_{delay_ms}.md"));
        let _ = fs::remove_file(&new_card);

        let idx1 = Arc::clone(&indexer);
        let b1 = Arc::clone(&barrier);
        let c1 = cfg.clone();
        let t_rebuild = thread::spawn(move || {
            b1.wait();
            idx1.rebuild_and_watch(&c1);
        });

        let idx2 = Arc::clone(&indexer);
        let b2 = Arc::clone(&barrier);
        let nc = new_card.clone();
        let t_archive = thread::spawn(move || {
            b2.wait();
            thread::sleep(Duration::from_millis(delay_ms));
            fs::write(
                &nc,
                "---\naliases:\n  - \"ArchivedDuringRebuild\"\n---\n# ArchivedDuringRebuild\n",
            )
            .unwrap();
            idx2.upsert_single_file(&nc);
        });

        t_archive.join().unwrap();
        t_rebuild.join().unwrap();
        thread::sleep(Duration::from_millis(200));

        let hits = indexer.search_cards("ArchivedDuringRebuild", 10);
        if hits.is_empty() {
            lost = true;
            eprintln!("Lost newly upserted card at delay={delay_ms}ms!");
            break;
        }
    }

    assert!(
        !lost,
        "rebuild_and_watch overwrote guard.cards and wiped out a card archived+upserted concurrently!"
    );
}
