<script lang="ts">
  import type { Safety } from "../lib/api";
  let { safety }: { safety: Safety } = $props();
  const LABELS: Record<Safety, [string, string]> = {
    safe: ["✓", "Safe to clear"],
    check: ["?", "Check first"],
    keep: ["•", "Keep"],
    system: ["•", "System"],
  };
  const [icon, label] = $derived(LABELS[safety]);
</script>

<span class="badge {safety}"><span class="icon" aria-hidden="true">{icon}</span>{label}</span>

<style>
  .badge {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 11.5px;
    color: var(--soft);
    white-space: nowrap;
  }
  .icon {
    display: inline-grid;
    place-items: center;
    width: 14px;
    height: 14px;
    border-radius: 50%;
    background: var(--track);
    color: var(--text);
    font-size: 9.5px;
    font-weight: 700;
  }
  .safe .icon {
    background: var(--good);
    color: #fff;
  }
  .check .icon {
    background: var(--warning);
    color: #191919;
  }
</style>
