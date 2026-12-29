<script lang="ts">
  import { api } from "../lib/api";
  import { count, size } from "../lib/format";
  import { attempt, session } from "../lib/session.svelte";
  const scan = $derived(session.scan);
  const percent = $derived(
    scan && scan.expected > 0 ? Math.min(99, (scan.bytes / scan.expected) * 100) : 0,
  );
</script>

{#if scan}
  <div class="scan" role="status">
    <div class="line">
      <span>Scanning {scan.name}</span>
      <button class="link" onclick={() => attempt(api.cancelScan)}>Stop</button>
    </div>
    <div class="track"><div style:width="{percent}%"></div></div>
    <span class="soft">{size(scan.bytes)}, {count(scan.files, "file")}</span>
  </div>
{/if}

<style>
  .scan {
    display: grid;
    gap: 4px;
  }
  .line {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    font-weight: 600;
  }
  .soft {
    font-size: 11.5px;
    font-variant-numeric: tabular-nums;
  }
  .track {
    height: 4px;
    border-radius: 2px;
    background: var(--track);
    overflow: hidden;
  }
  .track div {
    height: 100%;
    background: var(--accent);
    transition: width 0.2s linear;
  }
</style>
