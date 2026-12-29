# LitterBox

Disk space app for macOS and Windows. Read `README.md` for what it does.

- `crates/litterbox-core`: scanning, catalog, reports, cleaning. No user interface.
- `crates/litterbox-cli`: the `litterbox` command. Its `--json` output is an interface for agents.
- `desktop/`: Tauri app with a Svelte interface. It runs scans through the bundled command.

## Rules

- Clearing only moves folders to the Trash, so it can be undone. Emptying the Trash (`trash::purge`)
  is the only thing that deletes, and only what a person picked there. Do not run cleanup commands of
  other programs.
- A catalog rule may only be `safe` when its owner recreates the contents without help. Everything
  uncertain is `check`.
- Never clear a path that did not come from a scan's report, and never follow links.
- Scans get old. Whatever is cleared must be the very folder that was scanned (`identity.rs`) and be
  recognised again right before that. What must stay in it is looked for in the folder itself,
  because saved scans leave small folders out.
- Every change must work on both systems. Windows code does not compile on a Mac, so check it on
  Windows or in CI.
- Test with folders you created. Never test cleaning on real data.
- Tests that need a computer's data use the made-up one in `desktop/tests/demo.ts`.
- The icons are drawn from `app.svg` and `tray.svg` in `desktop/src-tauri/icons`. macOS needs the
  margin around `app.svg`; `icon.ico` and `tray.png` are cropped to the tile.
