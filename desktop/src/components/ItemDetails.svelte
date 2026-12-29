<script lang="ts">
  import { api, type Item, type Note } from "../lib/api";
  import { age } from "../lib/format";
  import { ask, attempt } from "../lib/session.svelte";
  let {
    path,
    item,
    note,
    browse,
  }: { path: string; item: Item; note: Note | null; browse?: (path: string) => void } = $props();
  /** Text in backticks is something to type. */
  const pieces = (text: string) => text.split("`");
</script>

{#snippet rich(text: string)}
  {#each pieces(text) as piece, index (index)}{#if index % 2}<code>
        {piece}
      </code>{:else}{piece}{/if}{/each}
{/snippet}

<div class="details">
  {#if note}
    <p class="note">
      <strong>{note.title}.</strong>
      {note.what}
      <span class="soft">Note by {note.by}, {age(note.at)}</span>
    </p>
  {/if}
  <p>{@render rich(item.what)}</p>
  {#if item.effect}<p><strong>If you clear it:</strong> {@render rich(item.effect)}</p>{/if}
  {#if item.tip}<p><strong>Tip:</strong> {@render rich(item.tip)}</p>{/if}
  <p class="path">{path}</p>
  <div class="actions">
    {#if browse}<button onclick={() => browse(path)}>See what is inside</button>{/if}
    <button onclick={() => ask(path)}>Ask an agent</button>
    <button onclick={() => attempt(() => api.reveal(path))}>
      {navigator.userAgent.includes("Windows") ? "Show in Explorer" : "Show in Finder"}
    </button>
  </div>
</div>

<style>
  .details {
    display: grid;
    gap: 7px;
    max-width: 76ch;
  }
  .note {
    border-left: 3px solid var(--accent);
    background: var(--accent-soft);
    padding: 7px 10px;
    border-radius: 0 6px 6px 0;
  }
  code {
    background: var(--track);
    border-radius: 4px;
    padding: 1px 5px;
    font-size: 12px;
    user-select: text;
    -webkit-user-select: text;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 7px;
    padding-top: 3px;
  }
</style>
