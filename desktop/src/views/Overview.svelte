<script lang="ts">
  import Badge from "../components/Badge.svelte";
  import ItemDetails from "../components/ItemDetails.svelte";
  import UsageBar from "../components/UsageBar.svelte";
  import { api, type Drive, type Report } from "../lib/api";
  import { age, count, size } from "../lib/format";
  import { ask, attempt, session } from "../lib/session.svelte";

  let {
    drive,
    browse,
    cleanUp,
  }: { drive: Drive; browse: (path: string) => void; cleanUp: () => void } = $props();

  const SMALL = 10_000_000;
  let report = $state<Report | null>(null);
  let open = $state<string | null>(null);
  let details = $state<string | null>(null);
  let showSmall = $state(false);

  $effect(() => {
    void session.version;
    const mount = drive.mount;
    if (drive.scanned_at === null) {
      report = null;
      return;
    }
    void attempt(() => api.report(mount), "page").then((found) => {
      if (found && mount === drive.mount) report = found;
    });
  });

  const owners = $derived(report?.owners.filter((owner) => owner.size >= SMALL) ?? []);
  const shown = $derived(showSmall ? owners : owners.slice(0, 25));
  const largest = $derived(owners[0]?.size ?? 1);
  const itemsOf = (owner: string) =>
    report?.items.filter((item) => item.owner === owner && item.size >= SMALL / 10) ?? [];
</script>

<header>
  <div>
    <h1>{drive.name}</h1>
    <p>
      <strong>{size(drive.free)} free</strong> of {size(drive.total)}
      {#if drive.days_left !== null && drive.days_left < 120}
        <span class="soft">· nearly full in about {count(drive.days_left, "day")}</span>
      {/if}
    </p>
  </div>
  <div class="buttons">
    {#if report}<button onclick={() => ask(drive.mount)}>Ask an agent</button>{/if}
    <button
      class={{ primary: !report }}
      disabled={session.scan !== null}
      onclick={() => attempt(() => api.startScan(drive.mount))}
    >
      {report ? "Scan again" : "Scan now"}
    </button>
  </div>
</header>

{#if !report}
  <div class="card empty">
    {#if session.scan?.mount === drive.mount}
      Looking through this drive. The first results appear when the scan is done.
    {:else if drive.scanned_at === null}
      This drive was not scanned yet.
    {/if}
  </div>
{:else}
  <section class="card pad">
    <UsageBar {report} />
    <p class="soft">Scanned {age(report.scanned_at)}</p>
  </section>

  {#if drive.ready + drive.trash > 0}
    <button class="ready" onclick={cleanUp}>
      <span>
        <strong>{size(drive.ready)} is safe to clear</strong>
        {#if drive.trash > SMALL}<span> and {size(drive.trash)} is in the Trash</span>{/if}
      </span>
      <span class="go">Review and clear</span>
    </button>
  {/if}

  <section class="card">
    <h2>What uses the space</h2>
    <ul>
      {#each shown as owner (owner.name)}
        <li>
          <button
            class="plain owner"
            aria-expanded={open === owner.name}
            onclick={() => (open = open === owner.name ? null : owner.name)}
          >
            <span class={["arrow", { down: open === owner.name }]} aria-hidden="true">›</span>
            <span class="name">{owner.name}</span>
            <span class="scale"><span style:width="{(owner.size / largest) * 100}%"></span></span>
            <span class="number">{size(owner.size)}</span>
          </button>
          {#if open === owner.name}
            <ul class="items">
              {#each itemsOf(owner.name) as item (item.path)}
                <li>
                  <button
                    class="plain item"
                    aria-expanded={details === item.path}
                    onclick={() => (details = details === item.path ? null : item.path)}
                  >
                    <span class="title">
                      {item.note && item.rule === "folder" ? item.note.title : item.title}
                      {#if details !== item.path}<span class="path">{item.path}</span>{/if}
                    </span>
                    <Badge safety={item.safety} />
                    <span class="number">{size(item.size)}</span>
                  </button>
                  {#if details === item.path}
                    <div class="more">
                      <ItemDetails path={item.path} {item} note={item.note} {browse} />
                    </div>
                  {/if}
                </li>
              {/each}
            </ul>
          {/if}
        </li>
      {/each}
    </ul>
    {#if owners.length > shown.length}
      <button class="link all" onclick={() => (showSmall = true)}>
        Show {count(owners.length - shown.length, "smaller one")}
      </button>
    {/if}
  </section>

  <section class="card">
    <h2>Used, but not part of the scan</h2>
    <ul>
      {#each report.reserved.filter((part) => part.size >= SMALL) as part (part.title)}
        <li class="reserved">
          <span><strong>{part.title}</strong> <span class="soft">{part.what}</span></span>
          <span class="number">{size(part.size)}</span>
        </li>
      {/each}
      <li class="reserved">
        <span>
          <strong>Hidden</strong>
          <span class="soft">
            Protected system files, local backup snapshots and what the file system needs for
            itself.
          </span>
        </span>
        <span class="number">{size(report.unexplained)}</span>
      </li>
    </ul>
    {#if report.unread.length}
      <details>
        <summary>{count(report.unread.length, "folder")} could not be read</summary>
        <ul>
          {#each report.unread as gap (gap.path)}
            <li class="path">{gap.path}: {gap.reason}</li>
          {/each}
        </ul>
      </details>
    {/if}
  </section>
{/if}

<style>
  header {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    gap: 16px;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .pad {
    padding: 16px;
    display: grid;
    gap: 10px;
  }
  .ready {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 16px;
    width: 100%;
    padding: 12px 16px;
    border-color: transparent;
    border-radius: 10px;
    background: var(--accent-soft);
    text-align: left;
    font-size: 14px;
  }
  .ready:hover:not(:disabled) {
    background: var(--accent-soft);
  }
  .go {
    color: var(--accent);
    font-weight: 600;
    white-space: nowrap;
  }
  .ready:hover .go {
    text-decoration: underline;
  }
  h2 {
    padding: 14px 16px 8px;
  }
  .owner {
    display: grid;
    grid-template-columns: 12px minmax(120px, 210px) 1fr 74px;
    align-items: center;
    gap: 10px;
    width: 100%;
    padding: 6px 16px;
    border-radius: 0;
  }
  .arrow {
    color: var(--soft);
    transition: transform 0.12s;
  }
  .down {
    transform: rotate(90deg);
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
  .items {
    background: var(--raised);
    border-block: 1px solid var(--line);
    padding: 4px 0;
  }
  .item {
    display: grid;
    grid-template-columns: 1fr 104px 74px;
    align-items: center;
    gap: 10px;
    width: 100%;
    padding: 6px 16px 6px 38px;
    border-radius: 0;
  }
  .title {
    min-width: 0;
  }
  .title .path {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .more {
    padding: 4px 16px 14px 38px;
  }
  .all,
  details {
    padding: 8px 16px 14px;
  }
  .reserved {
    display: flex;
    justify-content: space-between;
    gap: 16px;
    padding: 6px 16px;
  }
  details {
    color: var(--soft);
  }
</style>
