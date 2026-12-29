<script lang="ts">
  import { onMount } from "svelte";
  import DriveMeter from "./components/DriveMeter.svelte";
  import ScanProgress from "./components/ScanProgress.svelte";
  import { api } from "./lib/api";
  import { count, size } from "./lib/format";
  import { attempt, session, startSession } from "./lib/session.svelte";

  onMount(startSession);
  const overview = $derived(session.overview);
  const watched = $derived(overview?.drives.filter((drive) => drive.watched) ?? []);
  const ready = $derived(watched.reduce((total, drive) => total + drive.ready, 0));
  const trash = $derived(watched.reduce((total, drive) => total + drive.trash, 0));
  const problems = $derived([
    ...new Set([...Object.values(session.errors), ...Object.values(overview?.problems ?? {})]),
  ]);

  let height = $state(0);
  $effect(() => {
    if (height > 0) void attempt(() => api.resizePanel(height));
  });
</script>

<div class="panel" bind:offsetHeight={height}>
  {#each problems as problem (problem)}<p class="bad" role="alert">
      {problem}
    </p>{/each}
  {#each watched as drive (drive.mount)}
    <div class="drive">
      <div class="line">
        <strong>{drive.name}</strong>
        <span>{size(drive.free)} free</span>
      </div>
      <DriveMeter {drive} warnAt={overview?.warn_at ?? [20, 10]} />
      <div class="line soft">
        <span>{Math.round(drive.free_percent)}% of {size(drive.total)} free</span>
        {#if drive.days_left !== null && drive.days_left < 120}
          <span>nearly full in {count(drive.days_left, "day")}</span>
        {/if}
      </div>
    </div>
  {/each}
  {#if ready + trash > 0}
    <div class="wins">
      <div class="line"><span>Safe to clear</span><strong>{size(ready)}</strong></div>
      <div class="line"><span>In the Trash</span><strong>{size(trash)}</strong></div>
    </div>
  {/if}
  <ScanProgress />
  <button class="primary" onclick={() => attempt(api.openMain)}>
    {ready + trash > 0 ? "Review and clear" : "Open LitterBox"}
  </button>
</div>

<style>
  :global(body) {
    background: transparent;
  }
  .panel {
    display: grid;
    gap: 14px;
    padding: 16px;
    border: 1px solid var(--line);
    border-radius: 12px;
    background: var(--surface);
  }
  .drive,
  .wins {
    display: grid;
    gap: 5px;
  }
  .wins {
    padding: 10px 12px;
    border-radius: 8px;
    background: var(--accent-soft);
  }
  .line {
    display: flex;
    justify-content: space-between;
    gap: 10px;
    font-variant-numeric: tabular-nums;
  }
  .drive .soft {
    font-size: 12px;
  }
  .bad {
    padding: 8px 10px;
    border: 1px solid var(--critical);
    border-radius: 8px;
  }
  button {
    padding: 8px;
  }
</style>
