<script lang="ts">
  import type { Report } from "../lib/api";
  import { size } from "../lib/format";
  import { usageParts, type PartId } from "../lib/model";
  let { report }: { report: Report } = $props();
  const parts = $derived(usageParts(report));
  const share = (bytes: number) => (bytes / report.total) * 100;
  let active = $state<PartId | null>(null);
</script>

<div class="usage">
  <div class="bar" role="img" aria-label="Used space by type. The list below has the numbers.">
    {#each parts as part (part.id)}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class={["part", { dim: active && active !== part.id }]}
        style:width="{share(part.size)}%"
        onpointerenter={() => (active = part.id)}
        onpointerleave={() => (active = null)}
      >
        <div style:background="var(--{part.id})"></div>
      </div>
    {/each}
  </div>
  <ul>
    {#each parts as part (part.id)}
      <li
        class={{ dim: active && active !== part.id }}
        onpointerenter={() => (active = part.id)}
        onpointerleave={() => (active = null)}
      >
        <span class="dot" style:background="var(--{part.id})"></span>
        <span>{part.label}</span>
        <span class="soft number">{size(part.size)}</span>
      </li>
    {/each}
    <li>
      <span class="dot free"></span><span>Free</span>
      <span class="soft number">{size(report.free)}</span>
    </li>
  </ul>
</div>

<style>
  .usage {
    display: grid;
    gap: 12px;
  }
  .bar {
    display: flex;
    height: 30px;
    border-radius: 7px;
    overflow: hidden;
    background: var(--track);
  }
  .part {
    height: 100%;
    padding-right: 2px;
    min-width: 3px;
    background: var(--surface);
    transition: opacity 0.12s;
  }
  .part div {
    height: 100%;
  }
  .dim {
    opacity: 0.35;
  }
  ul {
    display: flex;
    flex-wrap: wrap;
    gap: 5px 18px;
  }
  li {
    display: flex;
    align-items: center;
    gap: 6px;
    transition: opacity 0.12s;
  }
  .dot {
    width: 9px;
    height: 9px;
    border-radius: 3px;
  }
  .free {
    background: var(--track);
  }
</style>
