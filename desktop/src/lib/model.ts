import type { DriveTrash, InTrash, Kind, Outcome, Plan, Report, Trashed, Win } from "./api";

/** The parts of the usage bar, in the order whose colors stay distinguishable side by side. */
export const PARTS = [
  { id: "personal", label: "Your files" },
  { id: "apps", label: "Apps and games" },
  { id: "projects", label: "Projects" },
  { id: "history", label: "Chat and app history" },
  { id: "caches", label: "Caches and builds" },
  { id: "machines", label: "Virtual machines and AI models" },
  { id: "trash", label: "Trash" },
  { id: "system", label: "System" },
] as const;
export type PartId = (typeof PARTS)[number]["id"];

const PART_OF: Record<Kind, PartId> = {
  personal: "personal",
  download: "personal",
  app: "apps",
  game: "apps",
  project: "projects",
  history: "history",
  cache: "caches",
  build: "caches",
  vm: "machines",
  model: "machines",
  trash: "trash",
  system: "system",
};

export function usageParts(report: Report) {
  const sizes = new Map<PartId, number>();
  const add = (part: PartId, size: number) => sizes.set(part, (sizes.get(part) ?? 0) + size);
  for (const item of report.items) add(PART_OF[item.kind], item.size);
  for (const part of report.reserved) add("system", part.size);
  add("system", report.unexplained);
  return PARTS.map((part) => ({ ...part, size: sizes.get(part.id) ?? 0 })).filter(
    (part) => part.size > 0,
  );
}

export type Section = "ready" | "check" | "recent";
export interface Group {
  key: string;
  section: Section;
  owner: string;
  title: string;
  effect: string;
  items: Win[];
}
const sum = (items: { freeable: number }[]) =>
  items.reduce((total, item) => total + item.freeable, 0);

/** One line per kind of thing, because there can be hundreds of build folders. */
export function groupWins(wins: Win[]): Group[] {
  const groups = new Map<string, Group>();
  for (const item of wins) {
    const section = item.recent ? "recent" : item.safety === "safe" ? "ready" : "check";
    // App caches share a rule but belong to different apps.
    const key = `${section} ${item.rule} ${item.owner}`;
    const group = groups.get(key);
    if (group) group.items.push(item);
    else
      groups.set(key, {
        key,
        section,
        owner: item.owner,
        title: item.group,
        effect: item.effect ?? "",
        items: [item],
      });
  }
  return [...groups.values()].sort((a, b) => sum(b.items) - sum(a.items));
}

/**
 * What a tick stands for. It ends when the folder becomes something else or is used again. It names
 * the drive, because things on a copied drive can have the same identity.
 */
export const tickOf = ({ mount, identity, rule, recent }: Win) =>
  `${mount} ${rule} ${recent} ${identity}`;
export const trashTickOf = (mount: string, { identity }: { identity: string }) =>
  `${mount} ${identity}`;

const inside = (path: string, folder: string) =>
  path.startsWith(folder) && /^[\\/]/.test(path.slice(folder.length));

/** Selected items without those that are inside another selected one. */
export function outermost<T extends { path: string }>(items: T[]): T[] {
  const paths = new Set(items.map((item) => item.path));
  return items.filter((item) => {
    for (let end = item.path.length - 1; end > 0; end--) {
      if (/[\\/]/.test(item.path[end]) && paths.has(item.path.slice(0, end))) return false;
    }
    return true;
  });
}

/** What clearing the selection moves to the Trash. */
export function selectionTotals(items: Win[]) {
  const chosen = outermost(items);
  return { size: sum(chosen), count: chosen.length };
}

/** What to do with something in the Trash, and how to show it. */
export type TrashPick = InTrash & { mount: string; size: number };

/** What is in the Trash because of these results. */
export function movedToTrash(outcomes: Outcome[], items: Win[]): TrashPick[] {
  const mounts = new Map(items.map((item) => [item.path, item.mount]));
  return outcomes.flatMap(({ path, trash, trashed }) => {
    const mount = mounts.get(path);
    return trash && mount ? [{ ...trash, mount, size: trashed }] : [];
  });
}

/** What to send to the backend for the selection, per drive. */
export function plans(items: Win[], trash: TrashPick[]): Plan[] {
  const drives = new Map<string, Plan>();
  const drive = (mount: string) => {
    const plan = drives.get(mount) ?? { mount, items: [], trash: [] };
    drives.set(mount, plan);
    return plan;
  };
  for (const { mount, path, rule, identity, recent } of outermost(items))
    drive(mount).items.push({ path, rule, identity, recent });
  for (const { mount, path, identity } of trash) drive(mount).trash.push({ path, identity });
  return [...drives.values()];
}

export interface TrashGroup {
  key: string;
  mount: string;
  label: string;
  items: Trashed[];
}
const AGES = [
  { label: "Today", days: 0 },
  { label: "Yesterday", days: 1 },
  { label: "Last 7 days", days: 7 },
  { label: "Last 30 days", days: 30 },
  { label: "Older than 30 days", days: Infinity },
];
const UNDATED = "No date";

/** Groups the Trash by when things were thrown away, newest first. */
export function groupTrash(drive: DriveTrash, now = new Date()): TrashGroup[] {
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime() / 1000;
  const groups = [...AGES.map((age) => age.label), UNDATED].map((label) => ({
    key: `${drive.mount} ${label}`,
    mount: drive.mount,
    label,
    items: [] as Trashed[],
  }));
  for (const item of drive.items) {
    const { trashed_at } = item;
    const group =
      trashed_at === null
        ? AGES.length
        : AGES.findIndex((age) => Math.ceil((today - trashed_at) / 86_400) <= age.days);
    groups[group].items.push(item);
  }
  return groups.filter((group) => group.items.length > 0);
}

/** Folder names from the drive down, for the path above the browser. */
export function breadcrumbs(path: string, mount: string, name: string) {
  const crumbs = [{ name, path: mount }];
  const separator = mount.includes("\\") ? "\\" : "/";
  let at = mount.replace(/[\\/]$/, "");
  const rest = path.slice(mount.length).split(separator).filter(Boolean);
  for (const part of rest) {
    at = `${at}${separator}${part}`;
    crumbs.push({ name: part, path: at });
  }
  return crumbs;
}

export function mountOf(path: string, mounts: string[]): string | undefined {
  return mounts
    .filter((mount) => path === mount || inside(path, mount.replace(/[\\/]$/, "")))
    .sort((a, b) => b.length - a.length)[0];
}

/** A random number in the usual notation. The app's pages cannot use `crypto.randomUUID`. */
export function newId(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = [...bytes].map((byte) => byte.toString(16).padStart(2, "0")).join("");
  return hex.replace(/^(.{8})(.{4})(.{4})(.{4})(.{12})$/, "$1-$2-$3-$4-$5");
}
