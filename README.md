# LitterBox

Shows what fills your drives, explains what each thing is, and clears what is safe to clear. For
macOS and Windows, from the menu bar or the system tray.

![LitterBox showing what fills a drive](docs/overview.png)

**[Download the newest version](https://github.com/oana-ffg/litterbox/releases/latest)**

- **macOS 13 or newer:** open the `macos.zip` and move LitterBox to Applications. It is signed and
  notarized, and runs on Apple and Intel processors.
- **Windows 10 or newer:** run the `windows-setup.exe`. It is not signed with a Windows certificate, so
  Windows may warn you. Choose **More info**, then **Run anyway**.

LitterBox then keeps itself up to date. You can turn that off in its settings.

## What it does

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

What LitterBox learns about your drives stays on your computer, in
`~/Library/Application Support/LitterBox` or `%APPDATA%\LitterBox`. There is no tracking. It uses the
network for two things:

- **Updates.** When it starts and then once a day it asks GitHub for the newest release, and installs it
  while the app is closed and idle. It only accepts updates signed with LitterBox's own key. "Update
  automatically" in the settings turns this off.
- **Reports, only when you send one.** "Report a problem" shows everything it is about to send: what you
  wrote, your email if you gave one, and the versions of LitterBox and your system. Diagnostics are off
  until you tick them. They hold sizes, settings and error numbers, but no folders or names. The
  report goes to the developer by email.

"Ask an agent" copies a question or opens your own agent app with it. What happens to it there is up to
that app.

## Development

```sh
cargo test -p litterbox-core -p litterbox      # scanner, catalog, cleaning
cd desktop && npm ci && npm run prepare:cli    # the app bundles the command line program
npm test && npm run test:ui                    # interface, against a made-up computer
npm run tauri -- build                         # installers
cargo test -p litterbox-desktop                # updates and reports, after a build
```

Set `LITTERBOX_DATA` to a folder to keep experiments away from your own scans.

To release, raise the version in `Cargo.toml`, `desktop/package.json` and
`desktop/src-tauri/tauri.conf.json`, merge that, wait for CI on `main`, and run `scripts/release.py`. It
explains its steps with `--help`.

To teach LitterBox about another folder, add a rule to
[`catalog.toml`](crates/litterbox-core/src/catalog.toml).
