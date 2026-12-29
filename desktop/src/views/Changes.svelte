<script lang="ts">
  import { api, type Changes, type Drive } from "../lib/api";
  import { age, signed, size } from "../lib/format";
  import { attempt, session } from "../lib/session.svelte";
  let { drive, browse }: { drive: Drive; browse: (path: string) => void } = $props();

  let days = $state(7);
  let changes = $state<Changes | null | undefined>();
  $effect(() => {
    void session.version;
    const wanted = { mount: drive.mount, days };
    if (drive.scanned_at === null) {
      changes = null;
      return;
    }
    void attempt(() => api.changes(wanted.mount, wanted.days), "page").then((found) => {
      if (wanted.mount === drive.mount && wanted.days === days) changes = found;
    });
  });
  const largest = $derived(Math.abs(changes?.items[0]?.delta ?? 1));
</script>

<header>
  <h1>What changed on {drive.name}</h1>
  <select bind:value={days} aria-label="Compare with">
    <option value={1}>Since yesterday</option>
    <option value={7}>In the last week</option>
    <option value={30}>In the last month</option>
    <option value={84}>In the last 12 weeks</option>
  </select>
</header>

{#if changes === null}
  <div class="card empty">
    There is only one scan so far. After the next one, this page shows what grew.
  </div>
{:else if changes}
  <p>
    <strong>{signed(changes.used_delta)}</strong> of used space since the scan from {age(
      changes.from,
    )}.
  </p>
  <section class="card">
    {#each changes.items as change (change.path)}
      <button class="plain" onclick={() => browse(change.mostly_in ?? change.path)}>
        <span class="name">
          {change.owner} <span class="soft">{change.title}</span>
          <span class="path">{change.mostly_in ?? change.path}</span>
        </span>
        <span class="half left">
          {#if change.delta < 0}
            <span style:width="{(-change.delta / largest) * 100}%"></span>
          {/if}
        </span>
        <span class="half right">
          {#if change.delta > 0}<span style:width="{(change.delta / largest) * 100}%"></span>{/if}
        </span>
        <span class="number" title="{size(change.before)} → {size(change.after)}">
          {signed(change.delta)}
        </span>
      </button>
    {:else}
      <p class="empty">Nothing changed by more than 20 MB.</p>
    {/each}
  </section>
{/if}

<style>
  header {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 16px;
  }
  select {
    padding: 5px 8px;
    border: 1px solid var(--line);
    border-radius: 7px;
    background: var(--surface);
  }
  .card {
    padding: 6px 0;
  }
  .card button {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 90px 90px 80px;
    align-items: center;
    width: 100%;
    padding: 6px 16px;
    border-radius: 0;
  }
  .name {
    min-width: 0;
    padding-right: 12px;
  }
  .path {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .half {
    display: flex;
    height: 10px;
  }
  .left {
    justify-content: flex-end;
    border-right: 1px solid var(--line);
  }
  .left span {
    border-radius: 4px 0 0 4px;
    background: var(--personal);
  }
  .right span {
    border-radius: 0 4px 4px 0;
    background: light-dark(#ec4647, #eb6263);
  }
</style>
