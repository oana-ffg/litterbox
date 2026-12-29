<script lang="ts">
  import { listen } from "@tauri-apps/api/event";
  import { onMount } from "svelte";
  import DriveMeter from "./components/DriveMeter.svelte";
  import ReportProblem from "./components/ReportProblem.svelte";
  import ScanProgress from "./components/ScanProgress.svelte";
  import { api } from "./lib/api";
  import { size } from "./lib/format";
  import { mountOf } from "./lib/model";
  import { attempt, session, startSession } from "./lib/session.svelte";
  import Browse from "./views/Browse.svelte";
  import Changes from "./views/Changes.svelte";
  import CleanUp from "./views/CleanUp.svelte";
  import Overview from "./views/Overview.svelte";
  import Settings from "./views/Settings.svelte";

  type Page = "overview" | "clean" | "changes" | "settings" | "browse";
  let page = $state<Page>("overview");
  /** Any path on the drive that is shown. */
  let place = $state("");
  let folder = $state("");
  let preselect = $state<string[] | null>(null);
  let reporting = $state<ReportProblem | null>(null);

  const drives = $derived(session.overview?.drives ?? []);
  const mount = $derived(
    mountOf(
      place,
      drives.map((drive) => drive.mount),
    ),
  );
  /** The startup drive comes first. */
  const drive = $derived(drives.find((drive) => drive.mount === mount) ?? drives[0]);

  function browse(path: string) {
    place = path;
    folder = path;
    page = "browse";
  }
  function show(next: Page) {
    preselect = null;
    page = next;
  }
  async function takeRequest() {
    const request = await attempt(api.takeRequest);
    if (request?.select.length) {
      preselect = request.select;
      place = request.select[0];
      page = "clean";
    } else if (request?.browse) {
      browse(request.browse);
    }
  }
  onMount(() => {
    const stop = startSession();
    void takeRequest();
    const listening = listen("request", takeRequest);
    return () => {
      stop();
      void listening.then((end) => end());
    };
  });
  const PAGES: { id: Page; label: string }[] = [
    { id: "overview", label: "Overview" },
    { id: "clean", label: "Clean up" },
    { id: "changes", label: "What changed" },
    { id: "settings", label: "Settings" },
  ];
</script>

<div class="window">
  <aside>
    <nav aria-label="Pages">
      {#each PAGES as entry (entry.id)}
        {const current = $derived(
          page === entry.id || (page === "browse" && entry.id === "overview"),
        )}
        <button
          class={["plain page", { current }]}
          aria-current={current ? "page" : undefined}
          onclick={() => show(entry.id)}
        >
          {entry.label}
          {#if entry.id === "settings" && session.overview?.app.update}
            <span class="soft">Update ready</span>
          {/if}
          {#if entry.id === "clean" && drive?.ready}
            <span class="soft number">{size(drive.ready)}</span>
          {/if}
        </button>
      {/each}
    </nav>
    <div class="drives">
      <h2>Drives</h2>
      {#each drives as entry (entry.mount)}
        <button
          class={["plain drive", { current: drive?.mount === entry.mount && page !== "settings" }]}
          onclick={() => {
            place = entry.mount;
            if (page !== "changes" && page !== "clean") show("overview");
          }}
        >
          <span class="label">
            <span>{entry.name}</span><span class="soft number">{size(entry.free)} free</span>
          </span>
          <DriveMeter drive={entry} warnAt={session.overview?.warn_at ?? [20, 10]} />
        </button>
      {/each}
    </div>
    <div class="scan"><ScanProgress /></div>
    <!-- The restart after an update would take a report along that could not be sent. -->
    <button
      class="plain page"
      disabled={session.updating === "installing"}
      onclick={() => reporting?.open()}
    >
      Report a problem…
    </button>
  </aside>

  <main>
    {#each Object.entries(session.errors) as [area, error] (area)}
      <div class="message bad" role="alert">
        <span>{error}</span>
        <button
          class="link"
          onclick={() => delete session.errors[area as keyof typeof session.errors]}
        >
          Close
        </button>
      </div>
    {/each}
    {#each Object.entries(session.overview?.problems ?? {}) as [area, problem] (area)}
      <div class="message bad" role="alert">
        <span>{problem}</span>
        <button class="link" onclick={() => attempt(() => api.dismissProblem(area))}>Close</button>
      </div>
    {/each}
    {#if session.overview && !session.overview.full_access && page !== "settings"}
      <div class="message">
        <span>
          <strong>Give LitterBox Full Disk Access</strong> to see your documents, photos, mail and Trash.
          Without it, part of your drive stays unexplained.
        </span>
        <button onclick={() => attempt(api.openPrivacySettings)}>Open System Settings</button>
      </div>
    {/if}
    {#if page === "settings"}
      <Settings />
    {:else if drive}
      {#if page === "clean"}
        <CleanUp {drive} {preselect} {browse} />
      {:else if page === "overview"}
        <Overview {drive} {browse} cleanUp={() => show("clean")} />
      {:else if page === "changes"}
        <Changes {drive} {browse} />
      {:else}
        <Browse path={folder} {drive} {browse} />
      {/if}
    {/if}
  </main>
  <ReportProblem bind:this={reporting} />
  {#if session.notice}<div class="notice" role="status">{session.notice}</div>{/if}
</div>

<style>
  .window {
    display: grid;
    grid-template-columns: 224px 1fr;
    height: 100%;
    background: var(--page);
  }
  aside {
    display: flex;
    flex-direction: column;
    gap: 22px;
    padding: 18px 12px;
    border-right: 1px solid var(--line);
    overflow-y: auto;
  }
  aside h2 {
    padding: 0 10px 4px;
    font-size: 11.5px;
    color: var(--soft);
  }
  nav,
  .drives {
    display: grid;
    gap: 2px;
  }
  .page {
    display: flex;
    justify-content: space-between;
    padding: 7px 10px;
  }
  .drive {
    display: grid;
    gap: 5px;
    padding: 8px 10px;
  }
  .label {
    display: flex;
    justify-content: space-between;
    gap: 8px;
  }
  .label span:first-child {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .current,
  .current:hover:not(:disabled) {
    background: var(--accent-soft);
  }
  .page.current {
    font-weight: 600;
  }
  .scan {
    margin-top: auto;
    padding: 0 10px;
  }
  main {
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 22px 26px;
    overflow-y: auto;
  }
  main > :global(*) {
    flex-shrink: 0;
    width: 100%;
    max-width: 900px;
    margin-inline: auto;
  }
  .message {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 16px;
    padding: 10px 14px;
    border-radius: 9px;
    border: 1px solid var(--warning);
    background: var(--surface);
  }
  .message span {
    user-select: text;
    -webkit-user-select: text;
  }
  .bad {
    border-color: var(--critical);
  }
  .message button {
    white-space: nowrap;
  }
  .notice {
    position: fixed;
    bottom: 22px;
    left: 50%;
    transform: translateX(-50%);
    padding: 9px 16px;
    border-radius: 9px;
    background: var(--text);
    color: var(--page);
    box-shadow: 0 6px 24px rgb(0 0 0 / 25%);
  }
</style>
