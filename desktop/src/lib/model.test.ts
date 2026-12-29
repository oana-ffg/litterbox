import { describe, expect, it } from "vitest";
import type { Report, Win } from "./api";
import { age, signed, size, useWindowsUnits } from "./format";
import {
  breadcrumbs,
  groupTrash,
  groupWins,
  mountOf,
  movedToTrash,
  outermost,
  plans,
  selectionTotals,
  usageParts,
  newId,
} from "./model";

const win = (path: string, extra: Partial<Win> = {}): Win => ({
  path,
  identity: `id ${path}`,
  rule: "build.cargo",
  group: "Rust build output",
  owner: "Code projects",
  title: "",
  kind: "build",
  safety: "safe",
  what: "",
  effect: null,
  tip: null,
  size: 1e9,
  total: 1e9,
  freeable: 1e9,
  modified: 0,
  clear: true,
  recent: false,
  suggested: true,
  note: null,
  mount: "/",
  blocked: null,
  ...extra,
});

describe("clean-up list", () => {
  it("groups by kind and separates what needs a look", () => {
    const groups = groupWins([
      win("/a/target"),
      win("/b/target", { freeable: 5e9 }),
      win("/c/target", { recent: true, suggested: false }),
      win("/logs", { rule: "mac.logs", safety: "check", suggested: false }),
    ]);
    expect(groups.map((group) => [group.section, group.items.length])).toEqual([
      ["ready", 2],
      ["recent", 1],
      ["check", 1],
    ]);
  });

  it("sends exactly what was shown, per drive", () => {
    expect(
      plans(
        [win("/a"), win("/a/target"), win("/Volumes/X/b", { mount: "/Volumes/X", rule: "npm" })],
        [{ path: "/T/x", identity: "id x", mount: "/", size: 1 }],
      ),
    ).toEqual([
      {
        mount: "/",
        items: [{ path: "/a", rule: "build.cargo", identity: "id /a", recent: false }],
        trash: [{ path: "/T/x", identity: "id x" }],
      },
      {
        mount: "/Volumes/X",
        items: [{ path: "/Volumes/X/b", rule: "npm", identity: "id /Volumes/X/b", recent: false }],
        trash: [],
      },
    ]);
  });

  it("knows where cleared folders went", () => {
    const trash = { path: "/Volumes/X/.Trashes/501/b", identity: "id in trash" };
    const outcome = { title: "", freed: 0, error: null };
    expect(
      movedToTrash(
        [
          { ...outcome, path: "/Volumes/X/b", trashed: 5, trash },
          { ...outcome, path: "/a", trashed: 0, trash: null, error: "in use" },
        ],
        [win("/a"), win("/Volumes/X/b", { mount: "/Volumes/X" })],
      ),
    ).toEqual([{ ...trash, mount: "/Volumes/X", size: 5 }]);
  });

  it("does not count a folder inside another selected folder twice", () => {
    const items = [
      win("/scratch/x", { freeable: 3e9 }),
      win("/scratch/x/repo/target"),
      win("/scratch/xy/target"),
    ];
    expect(outermost(items).map((item) => item.path)).toEqual(["/scratch/x", "/scratch/xy/target"]);
    expect(selectionTotals(items)).toEqual({ size: 4e9, count: 2 });
  });
});

it("adds up the usage bar to the used space", () => {
  const report = {
    items: [
      { kind: "cache", size: 3 },
      { kind: "build", size: 2 },
      { kind: "app", size: 4 },
    ],
    reserved: [{ size: 5 }],
    unexplained: 6,
  } as Report;
  expect(usageParts(report).map((part) => [part.id, part.size])).toEqual([
    ["apps", 4],
    ["caches", 5],
    ["system", 11],
  ]);
});

it("groups the Trash by day", () => {
  const now = new Date(2026, 11, 29, 9);
  const at = (day: number, hour: number) => new Date(2026, 11, day, hour).getTime() / 1000;
  const items = [at(29, 1), at(28, 23), at(28, 1), at(24, 5), at(1, 0), null].map(
    (trashed_at, index) => ({
      path: `${index}`,
      identity: `${index}`,
      name: `${index}`,
      original: null,
      size: 1,
      trashed_at,
    }),
  );
  const groups = groupTrash({ mount: "/", name: "Disk", items, error: null }, now);
  expect(groups.map((group) => [group.label, group.items.length])).toEqual([
    ["Today", 1],
    ["Yesterday", 2],
    ["Last 7 days", 1],
    ["Last 30 days", 1],
    ["No date", 1],
  ]);
});

it("finds the way back up on both systems", () => {
  expect(breadcrumbs("/Volumes/Data/a/b", "/Volumes/Data", "Data").map((c) => c.path)).toEqual([
    "/Volumes/Data",
    "/Volumes/Data/a",
    "/Volumes/Data/a/b",
  ]);
  expect(breadcrumbs("C:\\Users\\me", "C:\\", "Disk").map((c) => c.path)).toEqual([
    "C:\\",
    "C:\\Users",
    "C:\\Users\\me",
  ]);
  expect(breadcrumbs("/", "/", "Disk")).toHaveLength(1);
  expect(mountOf("/Volumes/Data/x", ["/", "/Volumes/Data"])).toBe("/Volumes/Data");
  expect(mountOf("/Volumes/Database", ["/", "/Volumes/Data"])).toBe("/");
});

it("writes sizes the way each system does", () => {
  expect([size(999), size(1500), size(1.25e9), size(2.5e11)]).toEqual([
    "999 bytes",
    "2 KB",
    "1.3 GB",
    "250 GB",
  ]);
  expect(signed(-2e9)).toBe("−2.0 GB");
  useWindowsUnits(true);
  expect(size(1024 ** 3)).toBe("1.0 GB");
  useWindowsUnits(false);
  expect(age(0, 3 * 3600)).toBe("3 hours ago");
});

it("makes random numbers in the notation the report service asks for", () => {
  expect(newId()).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  expect(newId()).not.toBe(newId());
});
