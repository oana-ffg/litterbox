<script lang="ts">
  import type { Drive } from "../lib/api";
  let { drive, warnAt }: { drive: Drive; warnAt: number[] } = $props();
  const used = $derived(100 - drive.free_percent);
  const last = $derived(Math.min(...warnAt));
  const first = $derived(Math.max(...warnAt));
  const level = $derived(
    !drive.watched || drive.free_percent > first
      ? ""
      : drive.free_percent <= last
        ? "critical"
        : "low",
  );
</script>

<div
  class="track"
  role="meter"
  aria-label="Used space"
  aria-valuemin="0"
  aria-valuemax="100"
  aria-valuenow={Math.round(used)}
>
  <div class="fill {level}" style:width="{used}%"></div>
</div>

<style>
  .track {
    height: 6px;
    border-radius: 3px;
    background: var(--track);
    overflow: hidden;
  }
  .fill {
    height: 100%;
    border-radius: 3px;
    background: var(--accent);
  }
  .low {
    background: var(--warning);
  }
  .critical {
    background: var(--critical);
  }
</style>
