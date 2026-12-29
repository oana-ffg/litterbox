<script lang="ts">
  import { listen } from "@tauri-apps/api/event";
  import { onMount } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import ItemDetails from "../components/ItemDetails.svelte";
  import { api, type DriveTrash, type Outcome, type Win } from "../lib/api";
  import { age, count, size } from "../lib/format";
  import {
    groupTrash,
    groupWins,
    outermost,
    selectionTotals,
    type Group,
    type Section,
    type TrashGroup,
  } from "../lib/model";
  import { attempt, session } from "../lib/session.svelte";

  let {
    preselect,
    browse,
  }: {
    /** Paths an agent asked to tick, instead of the usual suggestions. */
    preselect: string[] | null;
    browse: (path: string) => void;
  } = $props();

  let wins = $state<Win[] | null>(null);
  let trash = $state<DriveTrash[] | null>(null);
  const chosen = new SvelteSet<string>();
  const chosenTrash = new SvelteSet<string>();
  const open = new SvelteSet<string>();
  let details = $state<string | null>(null);
  let confirming = $state<HTMLDialogElement | null>(null);
  let working = $state(false);
  let cleared = $state(0);
  let results = $state<Outcome[] | null>(null);
  let unknown = $state<string[]>([]);
  /** Selections survive a reload, but a first load or a new request sets them. */
  let applied: string[] | null | undefined;

  async function load() {
    const found = await attempt(api.wins);
    if (!found) return;
    const ready = new Set(found.filter((win) => !win.blocked).map((win) => win.path));
    if (applied === undefined || applied !== preselect) {
      applied = preselect;
      chosen.clear();
      const wanted =
        preselect ?? found.filter((win) => win.suggested && !win.blocked).map((win) => win.path);
      for (const path of wanted) if (ready.has(path)) chosen.add(path);
      unknown = wanted.filter((path) => !ready.has(path));
    } else {
      for (const path of chosen) if (!ready.has(path)) chosen.delete(path);
    }
    wins = found;
  }
  async function loadTrash() {
    trash = (await attempt(api.trash)) ?? trash;
    const present = new Set(trash?.flatMap((drive) => drive.items.map((item) => item.path)));
    for (const path of chosenTrash) if (!present.has(path)) chosenTrash.delete(path);
  }

  $effect(() => {
    void session.version;
    void preselect;
    void load();
    void loadTrash();
  });
  onMount(() => {
    const listening = listen("cleared", () => cleared++);
    return () => void listening.then((stop) => stop());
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
      what: "Probably not needed, but only you know. These go to the Trash, so you can undo it.",
    },
    {
      id: "recent",
      title: "Used recently",
      what: "Clearing these is possible, but a project you are working on would have to rebuild them.",
    },
  ];
  const groups = $derived(groupWins(wins ?? []));
  const trashGroups = $derived((trash ?? []).flatMap((drive) => groupTrash(drive)));
  const picked = $derived((wins ?? []).filter((win) => chosen.has(win.path)));
  const totals = $derived(selectionTotals(picked));
  const pickedTrash = $derived(
    trashGroups.flatMap((group) => group.items).filter((item) => chosenTrash.has(item.path)),
  );
  const trashSize = $derived(pickedTrash.reduce((total, item) => total + item.size, 0));
  const steps = $derived(outermost(picked).length);

  const sum = (group: Group) => group.items.reduce((total, item) => total + item.freeable, 0);
  const trashSum = (group: TrashGroup) => group.items.reduce((total, item) => total + item.size, 0);
  const free = (group: Group) => group.items.filter((item) => !item.blocked);

  function toggleAll(set: SvelteSet<string>, paths: string[]) {
    const all = paths.every((path) => set.has(path));
    for (const path of paths)
      if (all) set.delete(path);
      else set.add(path);
  }
  function toggle(set: SvelteSet<string>, path: string) {
    if (!set.delete(path)) set.add(path);
  }

  async function clear() {
    confirming?.close();
    working = true;
    cleared = 0;
    results = null;
    const perDrive = (trash ?? [])
      .map((drive) => ({
        mount: drive.mount,
        paths: drive.items.map((item) => item.path).filter((path) => chosenTrash.has(path)),
      }))
      .filter((drive) => drive.paths.length > 0);
    results = (await attempt(() => api.clear([...chosen], perDrive))) ?? null;
    working = false;
    if (results) {
      chosen.clear();
      chosenTrash.clear();
    }
  }
  const failed = $derived(results?.filter((result) => result.error) ?? []);
  const freed = $derived(results?.reduce((total, result) => total + result.freed, 0) ?? 0);
</script>

{#snippet box(set: SvelteSet<string>, paths: string[], label: string)}
  {const picked = $derived(paths.filter((path) => set.has(path)).length)}
  <input
    type="checkbox"
    aria-label={label}
    checked={picked > 0 && picked === paths.length}
    indeterminate={picked > 0 && picked < paths.length}
    disabled={paths.length === 0 || working}
    onchange={() => toggleAll(set, paths)}
  />
{/snippet}

<h1>Clean up</h1>

{#if results}
  <div class="card result" role="status">
    <strong>Cleared {size(freed)}.</strong>
    {#if failed.length}
      <span>{count(failed.length, "thing")} could not be cleared:</span>
      <ul>
        {#each failed as result (result.path)}
          <li>{result.title}: {result.error} <span class="path">{result.path}</span></li>
        {/each}
      </ul>
    {/if}
    <button class="link" onclick={() => (results = null)}>Close</button>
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
  </div>
{/if}

{#if wins === null}
  <div class="card empty">Checking what is in use…</div>
{:else}
  {#each SECTIONS as section (section.id)}
    {const own = $derived(groups.filter((group) => group.section === section.id))}
    {#if own.length}
      <section class="card">
        <div class="head">
          <h2>{section.title}</h2>
          <p class="soft">{section.what}</p>
        </div>
        <ul>
          {#each own as group (group.key)}
            {const single = $derived(group.items.length === 1 ? group.items[0] : null)}
            <li>
              <div class="row">
                {@render box(
                  chosen,
                  free(group).map((item) => item.path),
                  `${group.owner}: ${group.title}`,
                )}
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
                  {Array.isArray(group.items[0].clear) ? "up to " : ""}{size(sum(group))}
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
                            {@render box(chosen, item.blocked ? [] : [item.path], item.path)}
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
    {:else}
      {#each trash as drive (drive.mount)}
        {const own = $derived(trashGroups.filter((group) => group.mount === drive.mount))}
        {#if drive.error}
          <p class="wait">{drive.name}: {drive.error}</p>
        {:else if own.length}
          <h3>{drive.name}</h3>
          <ul>
            {#each own as group (group.key)}
              <li>
                <div class="row">
                  {@render box(
                    chosenTrash,
                    group.items.map((item) => item.path),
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
                    {#each [...group.items]
                      .sort((a, b) => b.size - a.size)
                      .slice(0, 200) as item (item.path)}
                      <li class="row small">
                        {@render box(chosenTrash, [item.path], item.name)}
                        <span class="grow">
                          <span>{item.name}</span>
                          {#if item.original}<span class="path">{item.original}</span>{/if}
                        </span>
                        <span class="number">{size(item.size)}</span>
                      </li>
                    {/each}
                    {#if group.items.length > 200}
                      <li class="soft">and {count(group.items.length - 200, "smaller item")}</li>
                    {/if}
                  </ul>
                {/if}
              </li>
            {/each}
          </ul>
        {/if}
      {/each}
      {#if trashGroups.length === 0 && trash.every((drive) => !drive.error)}
        <p class="soft wait">Nothing in it.</p>
      {/if}
    {/if}
  </section>

  <footer class="card">
    {#if working}
      <span role="status">Clearing {Math.min(cleared + 1, steps)} of {steps}…</span>
    {:else}
      <span>
        <strong class="total">{size(totals.deleted + trashSize)}</strong> to free{#if totals.trashed}<span
            class="soft"
          >
            , {size(totals.trashed)} to move to the Trash
          </span>{/if}
      </span>
    {/if}
    {#if session.scan}<span class="soft">Available when the scan is done</span>{/if}
    <button
      class="primary"
      disabled={working || session.scan !== null || (chosen.size === 0 && chosenTrash.size === 0)}
      onclick={() => confirming?.showModal()}
    >
      Clear…
    </button>
  </footer>
{/if}

<dialog bind:this={confirming} aria-labelledby="confirm-title">
  <h2 id="confirm-title">Clear {size(totals.deleted + totals.trashed + trashSize)}?</h2>
  <ul class="plan">
    {#if totals.deletedCount}
      <li>
        <strong>{size(totals.deleted)}</strong> of caches and build output in {count(
          totals.deletedCount,
          "place",
        )} is deleted for good. It is rebuilt or downloaded when needed.
      </li>
    {/if}
    {#if totals.trashedCount}
      <li>
        <strong>{size(totals.trashed)}</strong> in {count(totals.trashedCount, "folder")} moves to the
        Trash. It uses space until you empty the Trash.
      </li>
    {/if}
    {#if pickedTrash.length}
      <li>
        <strong>{size(trashSize)}</strong> in the Trash ({count(pickedTrash.length, "item")}) is
        deleted for good. This cannot be undone.
      </li>
    {/if}
  </ul>
  <div class="buttons">
    <button onclick={() => confirming?.close()}>Cancel</button>
    <button class="primary" onclick={clear}>
      Clear {size(totals.deleted + totals.trashed + trashSize)}
    </button>
  </div>
</dialog>

<style>
  .head {
    padding: 14px 16px 8px;
  }
  h3 {
    padding: 8px 16px 2px;
    font-size: 12px;
    color: var(--soft);
    font-weight: 600;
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
