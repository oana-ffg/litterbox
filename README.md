# LitterBox

Shows what fills your drives, explains what each thing is, and clears what is safe to clear. For
macOS and Windows, from the menu bar or the system tray.

- **Explains, not just measures.** A catalog of about 130 known folders says what made each one,
  whether it can go, and what happens if it does. Folders it does not know can be handed to an AI
  agent with one click, and the agent's answer is saved for next time.
- **Clears the easy things.** Caches and build output that come back by themselves are ticked for
  you. It works on one drive at a time, starting with the one that holds the system. Whatever you
  clear moves to the Trash first, with one button to put it back and one to empty it.
- **Shows what grew.** Scans are kept, so "where did my space go this time?" has an answer.
- **Warns in time.** By default when a drive has 20% and 10% free.
- **Counts correctly.** APFS clones and hard links count once, and files that are only in iCloud or
  OneDrive count as nothing and are never downloaded.

## For agents

The `litterbox` command answers from the last saved scan, so it is instant and there is no need for
`du`. Install it from the app's settings.

```sh
litterbox status                    # free space on every drive
litterbox report --json             # what uses the space, by owner
litterbox explain ~/.codex --json   # what a folder is, and what is in it
litterbox changes --days 7          # what grew and shrank
litterbox wins                      # what can go, drive by drive
litterbox open --select <paths>     # tick items in the app for a person to clear
litterbox note <path> --title "..." --what "..." --safety check --by "Claude"
```

`litterbox clean` only shows a plan. `--apply` works after "Agents may clear safe items" is turned
on in the settings, and then only moves items to the Trash that are safe and not in use.

## Privacy

LitterBox has no network access of its own. Scans and notes stay in
`~/Library/Application Support/LitterBox` or `%APPDATA%\LitterBox`.

## Development

```sh
cargo test -p litterbox-core -p litterbox      # scanner, catalog, cleaning
cd desktop && npm ci && npm run prepare:cli    # the app bundles the command line program
npm test && npm run test:ui                    # interface, against a made-up computer
npm run tauri -- build                         # installers
python3 scripts/release-macos.py               # signed and notarized (run from the repository root)
```

Set `LITTERBOX_DATA` to a folder to keep experiments away from your own scans.

To teach LitterBox about another folder, add a rule to
[`catalog.toml`](crates/litterbox-core/src/catalog.toml).
