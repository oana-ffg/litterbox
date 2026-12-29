// Builds the command line program and puts it where Tauri bundles it from.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const run = (program, args) => execFileSync(program, args, { cwd: root, encoding: "utf8" });
const host = run("rustc", ["-vV"]).match(/^host: (.+)$/m)[1];
const target = process.env.TAURI_ENV_TARGET_TRIPLE ?? host;
const { target_directory } = JSON.parse(
  run("cargo", ["metadata", "--format-version", "1", "--no-deps"]),
);
const binaries = join(root, "desktop", "src-tauri", "binaries");
mkdirSync(binaries, { recursive: true });
function build(target) {
  execFileSync("cargo", ["build", "--release", "-p", "litterbox", "--target", target], {
    cwd: root,
    stdio: "inherit",
  });
  const end = target.includes("windows") ? ".exe" : "";
  const file = join(binaries, `litterbox-${target}${end}`);
  copyFileSync(join(target_directory, target, "release", `litterbox${end}`), file);
  return file;
}

// One app for every Mac needs one program that holds both kinds.
const universal = "universal-apple-darwin";
if (target === universal) {
  const files = ["aarch64-apple-darwin", "x86_64-apple-darwin"].map(build);
  run("lipo", ["-create", "-output", join(binaries, `litterbox-${universal}`), ...files]);
} else {
  build(target);
}
