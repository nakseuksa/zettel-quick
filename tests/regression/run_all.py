#!/usr/bin/env python3
"""Master regression runner for ZettelQuick (Rust unit + integration + frontend TS/CSS)."""

from pathlib import Path
import subprocess
import sys

REPO_ROOT = Path(__file__).resolve().parents[2]
REG_DIR = Path(__file__).resolve().parent


def run_step(label: str, cmd: list[str], cwd: Path = REPO_ROOT) -> int:
    print(f"\n=== [{label}] {' '.join(cmd)} ===", flush=True)
    proc = subprocess.run(cmd, cwd=str(cwd))
    print(f"--- [{label}] EXIT={proc.returncode} ---", flush=True)
    return proc.returncode


def main() -> int:
    steps: list[tuple[str, list[str]]] = [
        ("cargo-test-all", ["cargo", "test", "--manifest-path", "src-tauri/Cargo.toml"]),
        ("npm-build", ["npm.cmd" if sys.platform == "win32" else "npm", "run", "build"]),
    ]

    for script in sorted(REG_DIR.glob("reg_fe_*.mjs")):
        steps.append((script.name, ["node", str(script)]))

    failed: list[str] = []
    for label, cmd in steps:
        rc = run_step(label, cmd)
        if rc != 0:
            failed.append(f"{label} (exit={rc})")

    print("\n================ SUMMARY ================")
    if failed:
        print("FAILED STEPS:")
        for item in failed:
            print(f"  - {item}")
        return 1

    print(f"ALL {len(steps)} REGRESSION STEPS PASSED (EXIT=0)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
