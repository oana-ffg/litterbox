// A made-up computer behind the app's own commands, for screenshots and interface tests.
import type { Page } from "@playwright/test";
import type { DriveTrash, Explanation, Overview, Preferences, Report, Win } from "../src/lib/api";

const GB = 1e9;
const now = Math.floor(Date.now() / 1000);
const DAY = 86_400;

const win = (
  path: string,
  owner: string,
  group: string,
  gigabytes: number,
  extra: Partial<Win> = {},
): Win => ({
  path,
  identity: `disk:${path}`,
  rule: group,
  group,
  owner,
  title: group,
  kind: "cache",
  safety: "safe",
  what: `${group} that ${owner} keeps to work faster.`,
  effect: "It is downloaded or built again when needed.",
  tip: null,
  size: gigabytes * GB,
  total: gigabytes * GB,
  freeable: gigabytes * GB,
  modified: now - 20 * DAY,
  clear: true,
  recent: false,
  suggested: true,
  note: null,
  mount: "/",
  blocked: null,
  ...extra,
});
const target = (project: string, gigabytes: number, extra: Partial<Win> = {}) =>
  win(`/Users/sam/code/${project}/target`, "Code projects", "Rust build output", gigabytes, {
    kind: "build",
    title: `Rust build output: ${project}`,
    clear: true,
    ...extra,
  });

export const wins: Win[] = [
  target("orbit", 31.2),
  target("lantern", 12.4),
  target("tidepool", 4.8),
  target("harbor", 18.3, { recent: true, suggested: false, modified: now - 3600 }),
  win("/Users/sam/.npm/_cacache", "npm", "Download cache", 6.1),
  win("/Users/sam/.cache/uv", "uv (Python)", "Package cache", 3.9, {
    clear: true,
  }),
  win("/Users/sam/Library/Caches/Google/Chrome", "Google Chrome", "Browser cache", 2.1, {
    blocked: "Close Google Chrome first",
  }),
  win("/Users/sam/.codex/archived_sessions", "Codex", "Archived conversations", 23.9, {
    kind: "history",
    safety: "check",
    suggested: false,
    clear: true,
    effect: "Those archived conversations can no longer be opened.",
  }),
];
/** On another drive than the rest. */
export const archived = win(
  "/Volumes/Archive/scratch/target",
  "Code projects",
  "Rust build output",
  84,
  {
    kind: "build",
    mount: "/Volumes/Archive",
  },
);
const kept = (path: string, owner: string, title: string, gigabytes: number, extra: Partial<Win>) =>
  win(path, owner, title, gigabytes, { safety: "keep", clear: false, effect: null, ...extra });
const items = [
  ...wins,
  kept("/Users/sam/.codex/sessions", "Codex", "Conversation transcripts", 35.9, {
    kind: "history",
    what: "The full log of every Codex conversation. Screenshots are stored inside the text, so image-heavy threads can take several GB each.",
    tip: "Delete or archive old threads in Codex.",
  }),
  kept("/Users/sam/Pictures/Photos Library.photoslibrary", "Photos", "Photo library", 61, {
    kind: "personal",
  }),
  kept("/Applications/Xcode.app", "Xcode", "The app itself", 12.3, { kind: "app" }),
  kept("/Users/sam/.colima", "Docker (Colima)", "Virtual machines", 25.3, { kind: "vm" }),
  kept("/Users/sam/code/orbit", "Code projects", "orbit", 9.1, { kind: "project" }),
  kept("/Users/sam/.Trash", "Trash", "Trash", 9.5, { kind: "trash" }),
  kept("/private/var", "macOS", "System databases and logs", 8.2, {
    kind: "system",
    safety: "system",
  }),
];
const owners = [...new Set(items.map((item) => item.owner))]
  .map((name) => ({
    name,
    size: items.filter((item) => item.owner === name).reduce((total, item) => total + item.size, 0),
  }))
  .sort((a, b) => b.size - a.size);
const scanned = items.reduce((total, item) => total + item.size, 0);
const report: Report = {
  mount: "/",
  name: "Macintosh HD",
  total: 494 * GB,
  free: 88 * GB,
  used: 406 * GB,
  scanned_at: now - 5 * 3600,
  complete_access: true,
  owners,
  items: items.sort((a, b) => b.size - a.size),
  reserved: [
    { title: "macOS", what: "The sealed, read-only copy of macOS.", size: 13.8 * GB },
    { title: "Memory swap", what: "Memory that macOS moved to the drive.", size: 3.2 * GB },
  ],
  unexplained: 406 * GB - scanned - 17 * GB,
  unread: [{ path: "/private/var/protected", reason: "The system does not allow access" }],
};
export const overview: Overview = {
  windows: false,
  full_access: true,
  warn_at: [20, 10],
  scan: null,
  problems: {},
  app: { version: "0.2.0", update: null, checked: { at: now - 2 * 3600, error: null } },
  drives: [
    {
      id: "startup",
      mount: "/",
      name: "Macintosh HD",
      kind: "startup",
      total: report.total,
      free: report.free,
      free_percent: 17.8,
      watched: true,
      scanned_at: report.scanned_at,
      days_left: 23,
      ready: 60.5 * GB,
      trash: 9.5 * GB,
    },
    {
      id: "archive",
      mount: "/Volumes/Archive",
      name: "Archive",
      kind: "drive",
      total: 2000 * GB,
      free: 1210 * GB,
      free_percent: 60.5,
      watched: true,
      scanned_at: report.scanned_at,
      days_left: null,
      ready: 84 * GB,
      trash: 0,
    },
  ],
};
export const trash: DriveTrash[] = [
  {
    mount: "/",
    name: "Macintosh HD",
    error: null,
    items: [
      { name: "export", days: 0, gigabytes: 1.2, original: "/Users/sam/export" },
      { name: "old-build", days: 12, gigabytes: 8.3, original: null },
      ...Array.from({ length: 250 }, (_, index) => ({
        name: `note-${index}`,
        days: 400,
        gigabytes: 0,
        original: `/Users/sam/note-${index}`,
      })),
    ].map(({ name, days, gigabytes, original }) => ({
      path: `/Users/sam/.Trash/${name}`,
      identity: `trash:${name}`,
      name,
      original,
      size: gigabytes * GB,
      trashed_at: now - days * DAY,
    })),
  },
];
const explanation: Explanation = {
  path: "/Users/sam/.codex/sessions",
  size: 35.9 * GB,
  freeable: 35.9 * GB,
  modified: now - 600,
  item: items.find((item) => item.path.endsWith("/sessions"))!,
  is_item: true,
  note: {
    title: "Two huge threads",
    what: "Most of this is two image-heavy threads from October.",
    safety: "check",
    by: "Claude",
    at: now - 2 * DAY,
  },
  entries: ["2026", "2025", "index.jsonl"].map((name, index) => ({
    name,
    path: `/Users/sam/.codex/sessions/${name}`,
    folder: index < 2,
    size: [30, 5, 0.9][index] * GB,
    freeable: [30, 5, 0.9][index] * GB,
    modified: now - index * 40 * DAY,
    title: index === 2 ? "Log or conversation transcript" : null,
    safety: null,
  })),
  smaller: 0,
};
const preferences: Preferences = {
  warn_at: [20, 10],
  watch: {},
  schedule: "daily",
  ask_with: "t3",
  t3_repository: "sam/notes",
  agents_may_clean: false,
  update_automatically: true,
  start_at_login: true,
  command: "/Users/sam/.local/bin/litterbox",
};
const changes = {
  from: now - 7 * DAY,
  to: now,
  used_delta: 14.2 * GB,
  items: [
    ["Code projects", "Rust build output: orbit", "/Users/sam/code/orbit/target", 20, 31.2],
    ["Codex", "Conversation transcripts", "/Users/sam/.codex/sessions", 30.1, 35.9],
    ["npm", "Download cache", "/Users/sam/.npm/_cacache", 8.9, 6.1],
  ].map(([owner, title, path, before, after]) => ({
    owner,
    title,
    path,
    before: (before as number) * GB,
    after: (after as number) * GB,
    delta: ((after as number) - (before as number)) * GB,
    mostly_in: null,
  })),
};

/** Answers the app's commands, and records them in `window.calls`. */
export async function useDemo(page: Page, label = "main", answers: Record<string, unknown> = {}) {
  const all = {
    overview,
    report,
    wins: [...wins, archived],
    trash,
    changes,
    preferences,
    explain: explanation,
    take_request: null,
    ask: "copied",
    report_details: {
      version: "0.2.0",
      system: "macOS 27.2 (aarch64)",
      diagnostics: "Warnings at: [20, 10]%\nDrive (Startup): 88 GB of 494 GB free\n",
    },
    clear: [
      {
        path: wins[0].path,
        title: "Code projects",
        freed: 0,
        trashed: 31.2 * GB,
        trash: { path: "/Users/sam/.Trash/target", identity: "trash:target" },
        error: null,
      },
    ],
    put_back: [
      { path: wins[0].path, title: "target", freed: 0, trashed: 0, trash: null, error: null },
    ],
    ...answers,
  };
  await page.addInitScript(
    ([answers, label]) => {
      const calls: { command: string; input: unknown }[] = [];
      const listeners: { event: string; handler: (event: unknown) => void }[] = [];
      const changed = (newAnswers: Record<string, unknown>, event: string) => {
        Object.assign(answers, newAnswers);
        for (const listener of listeners)
          if (listener.event === event) listener.handler({ event, payload: null });
      };
      Object.assign(window, {
        calls,
        changed,
        __TAURI_INTERNALS__: {
          metadata: { currentWindow: { label }, currentWebview: { label, windowLabel: label } },
          transformCallback: (callback: (event: unknown) => void) => callback,
          invoke: async (command: string, input: unknown) => {
            if (command === "plugin:event|listen") {
              listeners.push(input as (typeof listeners)[number]);
              return 0;
            }
            calls.push({ command, input });
            const answer = (answers as Record<string, unknown>)[command];
            if (answer && typeof answer === "object" && "fails" in answer) throw answer.fails;
            if (answer === "never") return new Promise(() => {});
            if (answer && typeof answer === "object" && "late" in answer) {
              await new Promise((done) => setTimeout(done, 300));
              return answer.late;
            }
            return answer;
          },
        },
        __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: () => undefined },
      });
    },
    [all, label] as const,
  );
  await page.goto("/");
}

/** Changes what the app answers and tells the windows about it, as a scan would. */
export const change = (page: Page, answers: Record<string, unknown>, event = "changed") =>
  page.evaluate(
    ([answers, event]) =>
      (window as unknown as { changed: (...input: unknown[]) => void }).changed(answers, event),
    [answers, event] as const,
  );

export const calls = (page: Page, command: string) =>
  page.evaluate(
    (command) =>
      (window as unknown as { calls: { command: string; input: unknown }[] }).calls
        .filter((call) => call.command === command)
        .map((call) => call.input),
    command,
  );
