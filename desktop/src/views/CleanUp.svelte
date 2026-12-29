<script lang="ts">
  import { SvelteMap, SvelteSet } from "svelte/reactivity";
  import ItemDetails from "../components/ItemDetails.svelte";
  import { api, type Drive, type DriveTrash, type Win } from "../lib/api";
  import { cleaning, clear, putBack } from "../lib/cleaning.svelte";
  import { age, count, size } from "../lib/format";
  import {
    groupTrash,
    groupWins,
    selectionTotals,
    tickOf,
    trashTickOf,
    type Group,
    type Section,
    type TrashGroup,
    type TrashPick,
  } from "../lib/model";
  import { attempt, session } from "../lib/session.svelte";

  let {
    drive,
    preselect,
    browse,
  }: {
    /** Only this drive is shown and cleared. Ticks on the others wait. */
    drive: Drive;
    /** Paths an agent asked to tick, instead of the usual suggestions. */
    preselect: string[] | null;
    browse: (path: string) => void;
  } = $props();

  let wins = $state<Win[] | null>(null);
  let trash = $state<DriveTrash[] | null>(null);
  /** Ticks, so something new under the same name is not chosen. */
  const chosen = new SvelteSet<string>();
  const chosenTrash = new SvelteSet<string>();
  const open = new SvelteSet<string>();
  /** How many items of a Trash group are listed. Thousands at once would be slow. */
  const listed = new SvelteMap<string, number>();
  const PAGE = 200;
  let details = $state<string | null>(null);
  let dialog = $state<HTMLDialogElement | null>(null);
  /** What the dialog asks about. Agents and scans can change the list behind it. */
  let review = $state<{ items: Win[]; trash: TrashPick[] } | null>(null);
  let unknown = $state<string[]>([]);
  /** Selections survive a reload, but a first load or a new request sets them. */
  let applied: string[] | null | undefined;

  /** Counts the times the lists were loaded, so a slow old answer never replaces a newer one. */
  let loads = 0;

  async function load(turn: number) {
    const found = await attempt(api.wins, "page");
    if (!found || turn !== loads) return;
    const ready = new Map(
      found.filter((win) => !win.blocked).map((win) => [win.path, tickOf(win)]),
    );
    if (applied === undefined || applied !== preselect) {
      applied = preselect;
      chosen.clear();
      const wanted =
        preselect ?? found.filter((win) => win.suggested && !win.blocked).map((win) => win.path);
      for (const path of wanted) {
        const tick = ready.get(path);
        if (tick) chosen.add(tick);
      }
      unknown = wanted.filter((path) => !ready.has(path));
    } else {
      const present = new Set(ready.values());
      for (const tick of chosen) if (!present.has(tick)) chosen.delete(tick);
    }
    wins = found;
  }
  async function loadTrash(turn: number) {
    const found = await attempt(api.trash, "trash");
    if (!found || turn !== loads) return;
    trash = found;
    const present = new Set(
      trash.flatMap(({ mount, items }) => items.map((item) => trashTickOf(mount, item))),
    );
    for (const tick of chosenTrash) if (!present.has(tick)) chosenTrash.delete(tick);
  }

  /** Copies of a drive can have the same id, and different drives the same letter. */
  const shown = $derived(`${drive.id} ${drive.mount}`);
  $effect(() => {
    void shown;
    // It asks about the drive that was shown until now.
    dialog?.close();
  });
  $effect(() => {
    void session.version;
    void preselect;
    void shown;
    loads++;
    void load(loads);
    void loadTrash(loads);
  });
  const SECTIONS: { id: Section; title: string; what: string }[] = [
    {
      id: "ready",
      title: "Safe to clear",
      what: "Caches and build output that come back by themselves when something needs them.",
    },
    {
      id: "check",
      title: "Check first",
      what: "Probably not needed, but only you know.",
    },
    {
      id: "recent",
      title: "Used recently",
      what: "Clearing these is possible, but a project you are working on would have to rebuild them.",
    },
  ];
  const own = $derived((wins ?? []).filter((win) => win.mount === drive.mount));
  const groups = $derived(groupWins(own));
  const ownTrash = $derived(trash?.find(({ mount }) => mount === drive.mount));
  const trashGroups = $derived(ownTrash ? groupTrash(ownTrash) : []);
  const picked = $derived(own.filter((win) => chosen.has(tickOf(win))));
  const totals = $derived(selectionTotals(picked));
  const pickedTrash = $derived(
    (ownTrash?.items ?? [])
      .filter((item) => chosenTrash.has(trashTickOf(drive.mount, item)))
      .map((item) => ({ ...item, mount: drive.mount })),
  );
  /** Other drives with things an agent picked, so nobody misses them. */
  const elsewhere = $derived(
    (session.overview?.drives ?? []).filter(
      ({ mount }) =>
        mount !== drive.mount &&
        wins?.some((win) => win.mount === mount && !win.blocked && preselect?.includes(win.path)),
    ),
  );
  const total = (items: { size: number }[]) => items.reduce((sum, item) => sum + item.size, 0);
  const trashSize = $derived(total(pickedTrash));
  const asked = $derived(selectionTotals(review?.items ?? []));
  const askedTrash = $derived(review?.trash ?? []);
  /** Says the most important thing that is about to happen. */
  const verb = $derived(
    askedTrash.length > 0
      ? `Delete ${size(total(askedTrash))} for good`
      : `Move ${size(asked.size)} to the Trash`,
  );

  const sum = (group: Group) => group.items.reduce((total, item) => total + item.freeable, 0);
  const trashSum = (group: TrashGroup) => group.items.reduce((total, item) => total + item.size, 0);
  const free = (group: Group) => group.items.filter((item) => !item.blocked);

  function toggleAll(set: SvelteSet<string>, ticks: string[]) {
    const all = ticks.every((tick) => set.has(tick));
    for (const tick of ticks)
      if (all) set.delete(tick);
      else set.add(tick);
  }
  function toggle(set: SvelteSet<string>, key: string) {
    if (!set.delete(key)) set.add(key);
  }

  function ask(items: Win[], trash: TrashPick[]) {
    review = { items: $state.snapshot(items) as Win[], trash: $state.snapshot(trash) };
    dialog?.showModal();
  }
  async function confirm() {
    dialog?.close();
    if (!review) return;
    const { items, trash } = review;
    if (!(await clear(items, trash))) return;
    for (const item of items) chosen.delete(tickOf(item));
    for (const item of trash) chosenTrash.delete(trashTickOf(item.mount, item));
  }
  const results = $derived(cleaning.results);
  const busy = $derived(cleaning.working || session.scan !== null);
  const failed = $derived(results?.filter((result) => result.error) ?? []);
  const freed = $derived(results?.reduce((sum, result) => sum + result.freed, 0) ?? 0);
  const trashed = $derived(results?.reduce((sum, result) => sum + result.trashed, 0) ?? 0);
  const done = $derived((results?.length ?? 0) - failed.length);
</script>

{#snippet box(set: SvelteSet<string>, ticks: string[], label: string)}
  {const picked = $derived(ticks.filter((tick) => set.has(tick)).length)}
  <input
    type="checkbox"
    aria-label={label}
    checked={picked > 0 && picked === ticks.length}
    indeterminate={picked > 0 && picked < ticks.length}
    disabled={ticks.length === 0 || cleaning.working}
    onchange={() => toggleAll(set, ticks)}
  />
{/snippet}

<h1>Clean up {drive.name}</h1>
<p class="soft">
  Everything you clear moves to the Trash first, so you can put it back. Emptying the Trash frees
  the space.
</p>

{#if results}
  <div class="card result" role="status">
    {#if cleaning.returned && done}
      <strong>Put back {count(done, "thing")}.</strong>
    {:else if freed || (done && !trashed)}
      <strong>Freed {size(freed)}.</strong>
    {/if}
    {#if trashed}
      <strong>Moved {size(trashed)} to the Trash.</strong>
      <span>It uses space until you empty it. If something is missing now, put it back.</span>
    {/if}
    {#if cleaning.moved.length}
      {const left = $derived(total(cleaning.moved))}
      {#if left < trashed}
        <span>These buttons are for {size(left)} of it. The rest is listed below.</span>
      {/if}
      <div class="buttons">
        <button class="primary" disabled={busy} onclick={() => ask([], cleaning.moved)}>
          Empty these now…
        </button>
        <button disabled={busy} onclick={() => putBack(cleaning.moved)}> Put back </button>
      </div>
    {/if}
    {#if failed.length}
      <span>{count(failed.length, "problem")}:</span>
      <ul>
        {#each failed as result (result.path)}
          <li>{result.title}: {result.error} <span class="path">{result.path}</span></li>
        {/each}
      </ul>
    {/if}
    <button class="link" onclick={() => (cleaning.results = null)}>Close</button>
  </div>
{/if}
{#if preselect}
  <div class="card result">
    An agent picked these for you. Look them over before you clear them.
    {#if unknown.length}
      <span>These are in use or cannot be cleared here:</span>
      <ul>
        {#each unknown as path (path)}<li class="path">{path}</li>{/each}
      </ul>
    {/if}
    {#each elsewhere as other (other.mount)}
      <span>It also picked things on {other.name}. Choose that drive on the left to see them.</span>
    {/each}
  </div>
{/if}

{#if wins === null}
  <div class="card empty">Checking what is in use…</div>
{:else}
  {#if groups.length === 0}
    <div class="card empty">
      {drive.scanned_at === null
        ? "This drive was not scanned yet. You can do that on its Overview page."
        : "Nothing to clear on this drive."}
    </div>
  {/if}
  {#each SECTIONS as section (section.id)}
    {const members = $derived(groups.filter((group) => group.section === section.id))}
    {#if members.length}
      <section class="card">
        <div class="head">
          <h2>{section.title}</h2>
          <p class="soft">{section.what}</p>
        </div>
        <ul>
          {#each members as group (group.key)}
            {const single = $derived(group.items.length === 1 ? group.items[0] : null)}
            <li>
              <div class="row">
                {@render box(chosen, free(group).map(tickOf), `${group.owner}: ${group.title}`)}
                <button
                  class="plain grow"
                  aria-expanded={open.has(group.key)}
                  onclick={() => toggle(open, group.key)}
                >
                  <span class="title">
                    {group.owner} <span class="soft">{single ? single.title : group.title}</span>
                    {#if !single}<span class="soft">
                        · {count(group.items.length, "folder")}
                      </span>{/if}
                  </span>
                  <span class="soft effect">{single?.blocked ?? group.effect}</span>
                </button>
                <span class="number">
                  {size(sum(group))}
                </span>
              </div>
              {#if open.has(group.key)}
                <div class="inside">
                  {#if single}
                    <ItemDetails path={single.path} item={single} note={single.note} {browse} />
                  {:else}
                    <ul>
                      {#each group.items as item (item.path)}
                        <li>
                          <div class="row small">
                            {@render box(chosen, item.blocked ? [] : [tickOf(item)], item.path)}
                            <button
                              class="plain grow"
                              aria-expanded={details === item.path}
                              onclick={() => (details = details === item.path ? null : item.path)}
                            >
                              <span class="path">{item.path}</span>
                              <span class="soft effect">
                                {item.blocked ?? `Last change ${age(item.modified)}`}
                              </span>
                            </button>
                            <span class="number">{size(item.freeable)}</span>
                          </div>
                          {#if details === item.path}
                            <div class="inside">
                              <ItemDetails path={item.path} {item} note={item.note} {browse} />
                            </div>
                          {/if}
                        </li>
                      {/each}
                    </ul>
                  {/if}
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      </section>
    {/if}
  {/each}

  <section class="card">
    <div class="head">
      <h2>Trash</h2>
      <p class="soft">Already thrown away, but still using space. Clearing it cannot be undone.</p>
    </div>
    {#if trash === null}
      <p class="soft wait">Adding up the Trash…</p>
    {:else if ownTrash?.error}
      <p class="wait">{ownTrash.error}</p>
    {:else if trashGroups.length === 0}
      <p class="soft wait">Nothing in it.</p>
    {:else}
      <ul>
        {#each trashGroups as group (group.key)}
          <li>
            <div class="row">
              {@render box(
                chosenTrash,
                group.items.map((item) => trashTickOf(drive.mount, item)),
                `Trash on ${drive.name}: ${group.label}`,
              )}
              <button
                class="plain grow"
                aria-expanded={open.has(group.key)}
                onclick={() => toggle(open, group.key)}
              >
                <span class="title">
                  {group.label}
                  <span class="soft">· {count(group.items.length, "item")}</span>
                </span>
              </button>
              <span class="number">{size(trashSum(group))}</span>
            </div>
            {#if open.has(group.key)}
              <ul class="inside">
                {const limit = $derived(listed.get(group.key) ?? PAGE)}
                {#each [...group.items]
                  .sort((a, b) => b.size - a.size)
                  .slice(0, limit) as item (item.path)}
                  <li class="row small">
                    {@render box(chosenTrash, [trashTickOf(drive.mount, item)], item.name)}
                    <span class="grow">
                      <span>{item.name}</span>
                      {#if item.original}<span class="path">{item.original}</span>{/if}
                    </span>
                    {#if item.original}
                      <button
                        class="link"
                        disabled={busy}
                        aria-label={`Put back ${item.name}`}
                        onclick={() => putBack([{ ...item, mount: drive.mount }])}
                      >
                        Put back
                      </button>
                    {/if}
                    <span class="number">{size(item.size)}</span>
                  </li>
                {/each}
                {#if group.items.length > limit}
                  <li>
                    <button class="link" onclick={() => listed.set(group.key, limit + PAGE)}>
                      Show more ({count(group.items.length - limit, "smaller item")})
                    </button>
                  </li>
                {/if}
              </ul>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <footer class="card">
    {#if cleaning.working}
      <span role="status">
        {cleaning.moving > 1
          ? `Moving ${Math.min(cleaning.cleared + 1, cleaning.moving)} of ${cleaning.moving}…`
          : "Working…"}
      </span>
    {:else}
      <span>
        <strong class="total">{size(totals.size)}</strong> to move to the Trash{#if trashSize}<span
            class="soft"
          >
            , {size(trashSize)} in the Trash to delete for good
          </span>{/if}
      </span>
    {/if}
    {#if session.scan}<span class="soft">Available when the scan is done</span>{/if}
    <button
      class="primary"
      disabled={busy || (picked.length === 0 && pickedTrash.length === 0)}
      onclick={() => ask(picked, pickedTrash)}
    >
      Clear…
    </button>
  </footer>
{/if}

<dialog bind:this={dialog} aria-labelledby="confirm-title">
  <h2 id="confirm-title">{verb}?</h2>
  <ul class="plan">
    {#if asked.count}
      <li>
        <strong>{size(asked.size)}</strong> in {count(asked.count, "folder")} moves to the Trash. It uses
        space until you empty it, and until then you can put it back.
      </li>
    {/if}
    {#if askedTrash.length}
      <li>
        <strong>{size(total(askedTrash))}</strong> in the Trash ({count(askedTrash.length, "item")})
        is deleted for good. This cannot be undone.
      </li>
    {/if}
  </ul>
  <div class="buttons">
    <button onclick={() => dialog?.close()}>Cancel</button>
    <button class="primary" onclick={confirm}>{verb}</button>
  </div>
</dialog>

<style>
  .head {
    padding: 14px 16px 8px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 7px 16px;
  }
  .small {
    padding: 4px 16px 4px 0;
  }
  .grow {
    flex: 1;
    min-width: 0;
    display: grid;
  }
  .title {
    font-weight: 600;
  }
  .title .soft {
    font-weight: 400;
  }
  .effect {
    font-size: 12px;
  }
  .inside {
    padding: 4px 0 10px 41px;
  }
  .wait {
    padding: 4px 16px 14px;
  }
  .result {
    display: grid;
    gap: 6px;
    justify-items: start;
    padding: 12px 16px;
    border-color: var(--accent);
  }
  footer {
    position: sticky;
    bottom: 0;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 16px;
    padding: 12px 16px;
    box-shadow: 0 4px 24px rgb(0 0 0 / 14%);
  }
  footer > span:first-child {
    margin-right: auto;
  }
  .total {
    font-size: 17px;
  }
  dialog {
    width: 440px;
    padding: 20px;
    border: 1px solid var(--line);
    border-radius: 12px;
    background: var(--surface);
    color: var(--text);
  }
  dialog::backdrop {
    background: rgb(0 0 0 / 35%);
  }
  .plan {
    display: grid;
    gap: 10px;
    padding: 14px 0 20px;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
