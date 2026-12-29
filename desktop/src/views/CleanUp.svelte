<script lang="ts">
  import { listen } from "@tauri-apps/api/event";
  import { onMount } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import ItemDetails from "../components/ItemDetails.svelte";
  import { api, type DriveTrash, type Outcome, type Trashed, type Win } from "../lib/api";
  import { age, count, size } from "../lib/format";
  import {
    groupTrash,
    groupWins,
    plans,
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
  /** Identities, so something new under the same name is not chosen. */
  const chosen = new SvelteSet<string>();
  const chosenTrash = new SvelteSet<string>();
  const open = new SvelteSet<string>();
  let details = $state<string | null>(null);
  let dialog = $state<HTMLDialogElement | null>(null);
  /** What the dialog asks about. Agents and scans can change the list behind it. */
  let review = $state<{ items: Win[]; trash: (Trashed & { mount: string })[] } | null>(null);
  let working = $state(false);
  let cleared = $state(0);
  let results = $state<Outcome[] | null>(null);
  let unknown = $state<string[]>([]);
  /** Selections survive a reload, but a first load or a new request sets them. */
  let applied: string[] | null | undefined;

  async function load() {
    const found = await attempt(api.wins, "page");
    if (!found) return;
    const ready = new Map(
      found.filter((win) => !win.blocked).map((win) => [win.path, win.identity]),
    );
    if (applied === undefined || applied !== preselect) {
      applied = preselect;
      chosen.clear();
      const wanted =
        preselect ?? found.filter((win) => win.suggested && !win.blocked).map((win) => win.path);
      for (const path of wanted) {
        const identity = ready.get(path);
        if (identity) chosen.add(identity);
      }
      unknown = wanted.filter((path) => !ready.has(path));
    } else {
      const present = new Set(ready.values());
      for (const identity of chosen) if (!present.has(identity)) chosen.delete(identity);
    }
    wins = found;
  }
  async function loadTrash() {
    trash = (await attempt(api.trash, "trash")) ?? trash;
    const present = new Set(trash?.flatMap((drive) => drive.items.map((item) => item.identity)));
    for (const identity of chosenTrash) if (!present.has(identity)) chosenTrash.delete(identity);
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
  const picked = $derived((wins ?? []).filter((win) => chosen.has(win.identity)));
  const totals = $derived(selectionTotals(picked));
  const pickedTrash = $derived(
    (trash ?? []).flatMap((drive) =>
      drive.items
        .filter((item) => chosenTrash.has(item.identity))
        .map((item) => ({ ...item, mount: drive.mount })),
    ),
  );
  const total = (items: { size: number }[]) => items.reduce((sum, item) => sum + item.size, 0);
  const trashSize = $derived(total(pickedTrash));
  const asked = $derived(selectionTotals(review?.items ?? []));
  const askedTrash = $derived(review?.trash ?? []);
  const steps = $derived(asked.deletedCount + asked.trashedCount);
  const freeing = $derived(asked.deleted + total(askedTrash));
  /** Says the most important thing that is about to happen. */
  const verb = $derived(
    freeing > 0 ? `Clear ${size(freeing)}` : `Move ${size(asked.trashed)} to the Trash`,
  );

  const sum = (group: Group) => group.items.reduce((total, item) => total + item.freeable, 0);
  const trashSum = (group: TrashGroup) => group.items.reduce((total, item) => total + item.size, 0);
  const free = (group: Group) => group.items.filter((item) => !item.blocked);

  function toggleAll(set: SvelteSet<string>, identities: string[]) {
    const all = identities.every((identity) => set.has(identity));
    for (const identity of identities)
      if (all) set.delete(identity);
      else set.add(identity);
  }
  function toggle(set: SvelteSet<string>, key: string) {
    if (!set.delete(key)) set.add(key);
  }

  function ask() {
    review = { items: $state.snapshot(picked) as Win[], trash: $state.snapshot(pickedTrash) };
    dialog?.showModal();
  }
  async function clear() {
    dialog?.close();
    if (!review) return;
    working = true;
    cleared = 0;
    results = null;
    const { items, trash } = review;
    results = (await attempt(() => api.clear(plans(items, trash)))) ?? null;
    working = false;
    if (results) {
      for (const { identity } of items) chosen.delete(identity);
      for (const { identity } of trash) chosenTrash.delete(identity);
    }
  }
  const failed = $derived(results?.filter((result) => result.error) ?? []);
  const freed = $derived(results?.reduce((sum, result) => sum + result.freed, 0) ?? 0);
  const trashed = $derived(results?.reduce((sum, result) => sum + result.trashed, 0) ?? 0);
</script>

{#snippet box(set: SvelteSet<string>, identities: string[], label: string)}
  {const picked = $derived(identities.filter((identity) => set.has(identity)).length)}
  <input
    type="checkbox"
    aria-label={label}
    checked={picked > 0 && picked === identities.length}
    indeterminate={picked > 0 && picked < identities.length}
    disabled={identities.length === 0 || working}
    onchange={() => toggleAll(set, identities)}
  />
{/snippet}

<h1>Clean up</h1>

{#if results}
  <div class="card result" role="status">
    <strong>Freed {size(freed)}.</strong>
    {#if trashed}
      <span>Moved {size(trashed)} to the Trash, where it uses space until you empty it.</span>
    {/if}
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
                  free(group).map((item) => item.identity),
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
                            {@render box(chosen, item.blocked ? [] : [item.identity], item.path)}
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
                    group.items.map((item) => item.identity),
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
                        {@render box(chosenTrash, [item.identity], item.name)}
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
      onclick={ask}
    >
      Clear…
    </button>
  </footer>
{/if}

<dialog bind:this={dialog} aria-labelledby="confirm-title">
  <h2 id="confirm-title">{verb}?</h2>
  <ul class="plan">
    {#if asked.deletedCount}
      <li>
        <strong>{size(asked.deleted)}</strong> of caches and build output in {count(
          asked.deletedCount,
          "place",
        )} is deleted for good. It is rebuilt or downloaded when needed.
      </li>
    {/if}
    {#if asked.trashedCount}
      <li>
        <strong>{size(asked.trashed)}</strong> in {count(asked.trashedCount, "folder")} moves to the Trash.
        It uses space until you empty the Trash.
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
    <button class="primary" onclick={clear}>{verb}</button>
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
