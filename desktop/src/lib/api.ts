// The desktop backend, typed. Sizes are bytes and times are Unix seconds.
import { invoke } from "@tauri-apps/api/core";

export type Safety = "safe" | "check" | "keep" | "system";
export type Kind =
  | "cache"
  | "build"
  | "history"
  | "app"
  | "download"
  | "trash"
  | "system"
  | "project"
  | "personal"
  | "model"
  | "vm"
  | "game";

export interface Reserved {
  title: string;
  what: string;
  size: number;
}
export interface Drive {
  /** Stays with the drive, also when another one gets the same letter. */
  id: string;
  mount: string;
  name: string;
  kind: "startup" | "drive" | "backup";
  total: number;
  free: number;
  free_percent: number;
  watched: boolean;
  scanned_at: number | null;
  days_left: number | null;
  ready: number;
  trash: number;
}
export interface ScanStatus {
  mount: string;
  name: string;
  background: boolean;
  files: number;
  bytes: number;
  expected: number;
}
export interface Overview {
  windows: boolean;
  full_access: boolean;
  drives: Drive[];
  scan: ScanStatus | null;
  problems: Record<string, string>;
  warn_at: number[];
  app: AppStatus;
}
export interface AppStatus {
  version: string;
  /** A newer version that can be installed. */
  update: string | null;
  /** Someone asked for it, and a restart follows. */
  installing: boolean;
  checked: { at: number; error: string | null } | null;
}
/** What a report says about the app and the computer. */
export interface ReportDetails {
  version: string;
  system: string;
  diagnostics: string;
}
export interface Problem {
  id: string;
  message: string;
  reply_to: string;
  diagnostics: string | null;
}
export interface Note {
  title: string;
  what: string;
  safety: Safety | null;
  by: string;
  at: number;
}
export interface Item {
  path: string;
  /** Tells a folder apart from another one that takes its place. */
  identity: string | null;
  rule: string;
  group: string;
  owner: string;
  title: string;
  kind: Kind;
  safety: Safety;
  what: string;
  effect: string | null;
  tip: string | null;
  size: number;
  total: number;
  freeable: number;
  modified: number;
  clear: boolean;
  recent: boolean;
  suggested: boolean;
  note: Note | null;
}
export interface Win extends Item {
  identity: string;
  mount: string;
  blocked: string | null;
}
export interface Report {
  mount: string;
  name: string;
  total: number;
  free: number;
  used: number;
  scanned_at: number;
  complete_access: boolean;
  owners: { name: string; size: number }[];
  items: Item[];
  reserved: Reserved[];
  unexplained: number;
  unread: { path: string; reason: string }[];
}
export interface Entry {
  name: string;
  path: string;
  folder: boolean;
  size: number;
  freeable: number;
  modified: number;
  title: string | null;
  safety: Safety | null;
}
export interface Explanation {
  path: string;
  size: number;
  freeable: number;
  modified: number;
  item: Item;
  is_item: boolean;
  note: Note | null;
  entries: Entry[];
  smaller: number;
}
export interface Change {
  path: string;
  owner: string;
  title: string;
  before: number;
  after: number;
  delta: number;
  mostly_in: string | null;
}
export interface Changes {
  from: number;
  to: number;
  used_delta: number;
  items: Change[];
}
export interface Outcome {
  path: string;
  title: string;
  freed: number;
  /** Moved to the Trash, where it still uses space. */
  trashed: number;
  /** Where it is in the Trash now. */
  trash: InTrash | null;
  error: string | null;
}
export interface Trashed {
  path: string;
  identity: string;
  name: string;
  /** Where it can be put back, when somebody knows. */
  original: string | null;
  size: number;
  /** Not every drive remembers it. */
  trashed_at: number | null;
}
/** Something in the Trash, exactly as it was shown. */
export interface InTrash {
  path: string;
  identity: string;
}
/** What to clear on one drive, exactly as it was shown. */
export interface Plan {
  mount: string;
  items: { path: string; rule: string; identity: string; recent: boolean }[];
  trash: InTrash[];
}
export interface DriveTrash {
  mount: string;
  name: string;
  items: Trashed[];
  error: string | null;
}
export interface Settings {
  warn_at: number[];
  watch: Record<string, boolean>;
  schedule: "daily" | "weekly" | "off";
  ask_with: "copy" | "t3" | "copilot";
  t3_repository: string;
  agents_may_clean: boolean;
  update_automatically: boolean;
}
export interface Preferences extends Settings {
  start_at_login: boolean;
  command: string | null;
}
export interface OpenRequest {
  select: string[];
  browse: string | null;
}

export const api = {
  overview: () => invoke<Overview>("overview"),
  report: (mount: string) => invoke<Report>("report", { mount }),
  explain: (path: string) => invoke<Explanation>("explain", { path }),
  changes: (mount: string, days: number) => invoke<Changes | null>("changes", { mount, days }),
  wins: () => invoke<Win[]>("wins"),
  clear: (plans: Plan[]) => invoke<Outcome[]>("clear", { plans }),
  putBack: (plans: Plan[]) => invoke<Outcome[]>("put_back", { plans }),
  trash: () => invoke<DriveTrash[]>("trash"),
  startScan: (mount: string) => invoke<void>("start_scan", { mount }),
  cancelScan: () => invoke<void>("cancel_scan"),
  preferences: () => invoke<Preferences>("preferences"),
  /** Settings that are not mentioned stay as they are, and so do other drives in `watch`. */
  changeSettings: (changes: Partial<Settings>) => invoke<void>("change_settings", { changes }),
  setStartAtLogin: (enabled: boolean) => invoke<void>("set_start_at_login", { enabled }),
  installCommand: () => invoke<void>("install_command"),
  ask: (path: string) => invoke<"copied" | "opened">("ask", { path }),
  reveal: (path: string) => invoke<void>("reveal", { path }),
  openPrivacySettings: () => invoke<void>("open_privacy_settings"),
  takeRequest: () => invoke<OpenRequest | null>("take_request"),
  openMain: () => invoke<void>("open_main"),
  resizePanel: (height: number) => invoke<void>("resize_panel", { height }),
  checkForUpdate: () => invoke<void>("check_for_update"),
  /** Starts the app again when it worked. */
  installUpdate: () => invoke<void>("install_update"),
  reportDetails: () => invoke<ReportDetails>("report_details"),
  sendReport: (report: Problem) => invoke<void>("send_report", { report }),
  copyText: (text: string) => invoke<void>("copy_text", { text }),
  openIssues: () => invoke<void>("open_issues"),
  dismissProblem: (area: string) => invoke<void>("dismiss_problem", { area }),
};
