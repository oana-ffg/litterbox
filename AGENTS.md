# LitterBox

Disk space app for macOS and Windows. Read `README.md` for what it does.

- `crates/litterbox-core`: scanning, catalog, reports, cleaning. No user interface.
- `crates/litterbox-cli`: the `litterbox` command. Its `--json` output is an interface for agents.
- `desktop/`: Tauri app with a Svelte interface. It runs scans through the bundled command.

## Rules

- This app deletes files. A catalog rule may only be `safe` when its owner recreates the contents
  without help. Everything uncertain is `check`, which always goes to the Trash.
- Never delete a path that did not come from a scan's report, and never follow links.
- Scans get old. Whatever is deleted must be recognised again right before that, by the evidence
  that made it an item: its place or its contents.
- Every change must work on both systems. Windows code does not compile on a Mac, so check it on
  Windows or in CI.
- Test with folders you created. Never test cleaning on real data.
- Tests that need a computer's data use the made-up one in `desktop/tests/demo.ts`.
