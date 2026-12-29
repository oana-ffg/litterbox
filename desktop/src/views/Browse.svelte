<script lang="ts">
  import Badge from "../components/Badge.svelte";
  import ItemDetails from "../components/ItemDetails.svelte";
  import { api, type Drive, type Explanation } from "../lib/api";
  import { age, size } from "../lib/format";
  import { breadcrumbs } from "../lib/model";
  import { attempt, session } from "../lib/session.svelte";
  let { path, drive, browse }: { path: string; drive: Drive; browse: (path: string) => void } =
    $props();

  let found = $state<Explanation | null>(null);
  $effect(() => {
    void session.version;
    const wanted = path;
    void attempt(() => api.explain(wanted), "page").then((answer) => {
      if (wanted === path) found = answer ?? null;
    });
  });
  const crumbs = $derived(breadcrumbs(path, drive.mount, drive.name));
  const largest = $derived(Math.max(found?.entries[0]?.size ?? 0, 1));
</script>

<nav aria-label="Folder">
  {#each crumbs as crumb, index (crumb.path)}
    {#if index}<span class="soft">›</span>{/if}
    <button class="link" disabled={crumb.path === path} onclick={() => browse(crumb.path)}>
      {crumb.name}
    </button>
  {/each}
</nav>

{#if found}
  <section class="card about">
    <div class="line">
      <h1>{size(found.size)}</h1>
      <Badge safety={found.item.safety} />
    </div>
    <h2>
      {#if !found.is_item}<span class="soft">Part of</span>{/if}
      {found.item.owner}: {found.item.title}
    </h2>
    {#if found.freeable < found.size * 0.95}
      <p>
        Deleting it would free only {size(found.freeable)}, because other files share its storage.
      </p>
    {/if}
    <ItemDetails path={found.path} item={found.item} note={found.note} />
  </section>
  {#if found.entries.length}
    <section class="card list">
      {#each found.entries as entry (entry.path)}
        <button class="plain" disabled={!entry.folder} onclick={() => browse(entry.path)}>
          <span class="name">
            <span aria-hidden="true">{entry.folder ? "📁" : "📄"}</span>
            {entry.name}
            {#if entry.title}<span class="soft">{entry.title}</span>{/if}
          </span>
          <span class="scale"><span style:width="{(entry.size / largest) * 100}%"></span></span>
          <span class="soft when">{entry.modified ? age(entry.modified) : ""}</span>
          <span class="number">{size(entry.size)}</span>
        </button>
      {/each}
      {#if found.smaller > 1_000_000}
        <p class="soft rest">Smaller files and folders: {size(found.smaller)}</p>
      {/if}
    </section>
  {/if}
{/if}

<style>
  nav {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  nav button:disabled {
    color: var(--text);
    opacity: 1;
    font-weight: 600;
  }
  .about {
    display: grid;
    gap: 8px;
    padding: 16px;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .list {
    padding: 6px 0;
  }
  .list button {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 150px 100px 74px;
    align-items: center;
    gap: 10px;
    width: 100%;
    padding: 5px 16px;
    border-radius: 0;
    opacity: 1;
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .scale {
    height: 8px;
  }
  .scale span {
    display: block;
    height: 100%;
    min-width: 2px;
    border-radius: 0 4px 4px 0;
    background: var(--bar);
  }
  .when {
    font-size: 12px;
    text-align: right;
  }
  .rest {
    padding: 6px 16px;
  }
</style>
