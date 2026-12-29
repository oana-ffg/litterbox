// What is being cleared, and what came of it. Kept here, so it outlasts a visit to another page.
import { listen } from "@tauri-apps/api/event";
import { api, type Outcome, type Win } from "./api";
import { movedToTrash, plans, selectionTotals, type TrashPick } from "./model";
import { attempt } from "./session.svelte";

export const cleaning = $state({
  working: false,
  /** How many folders are being moved to the Trash, and how many of them were. */
  moving: 0,
  cleared: 0,
  results: null as Outcome[] | null,
  /** What the last clearing moved to the Trash, until it is emptied or put back. */
  moved: [] as TrashPick[],
  /** Whether the results are about putting things back. */
  returned: false,
});

async function run(action: () => Promise<Outcome[]>, folders: number) {
  Object.assign(cleaning, {
    working: true,
    moving: folders,
    cleared: 0,
    results: null,
    moved: [],
    returned: false,
  });
  const results =
    (await attempt(async () => {
      const stop = await listen("cleared", () => cleaning.cleared++);
      try {
        return await action();
      } finally {
        stop();
      }
    })) ?? null;
  cleaning.results = results;
  cleaning.working = false;
  return results;
}

/** Moves items to the Trash and deletes things in it. Says whether it got to try. */
export async function clear(items: Win[], trash: TrashPick[]): Promise<boolean> {
  const results = await run(() => api.clear(plans(items, trash)), selectionTotals(items).count);
  if (results) cleaning.moved = movedToTrash(results, items);
  return results !== null;
}

export async function putBack(trash: TrashPick[]) {
  cleaning.returned = (await run(() => api.putBack(plans([], trash)), 0)) !== null;
}
