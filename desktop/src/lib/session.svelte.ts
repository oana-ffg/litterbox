// What every window keeps up to date: drives, the running scan and problems.
import { listen } from "@tauri-apps/api/event";
import { api, type Overview, type ScanStatus } from "./api";
import { useWindowsUnits } from "./format";

export const session = $state({
  overview: null as Overview | null,
  scan: null as ScanStatus | null,
  /** Goes up when scans, notes or settings changed, so pages know to load again. */
  version: 0,
  error: "",
  notice: "",
});

/** Runs an action and shows its error, if any, at the top of the window. */
export async function attempt<T>(action: () => Promise<T>): Promise<T | undefined> {
  try {
    const result = await action();
    session.error = "";
    return result;
  } catch (error) {
    session.error = String(error);
    return undefined;
  }
}

async function refresh() {
  const overview = await attempt(api.overview);
  if (!overview) return;
  useWindowsUnits(overview.windows);
  session.overview = overview;
  session.scan = overview.scan;
}

export function startSession() {
  void refresh();
  const listeners = [
    listen("changed", async () => {
      await refresh();
      session.version++;
    }),
    listen("space", refresh),
    listen<ScanStatus | null>("scan", ({ payload }) => {
      session.scan = payload;
    }),
  ];
  return () => {
    for (const listener of listeners) void listener.then((stop) => stop());
  };
}

let clearing: ReturnType<typeof setTimeout> | undefined;
export function notify(message: string) {
  session.notice = message;
  clearTimeout(clearing);
  clearing = setTimeout(() => (session.notice = ""), 6000);
}

/** Hands a question about a folder or drive to the agent chosen in Settings. */
export async function ask(path: string) {
  const result = await attempt(() => api.ask(path));
  if (result === "copied") notify("Question copied. Paste it into your agent's chat.");
  if (result === "opened") notify("Opened a new chat with the question filled in.");
}
