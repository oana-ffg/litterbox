<script lang="ts">
  import { api, type Drive, type Preferences, type Settings } from "../lib/api";
  import { age } from "../lib/format";
  import { attempt, session } from "../lib/session.svelte";

  let preferences = $state<Preferences | null>(null);
  const load = async () => {
    preferences = (await attempt(api.preferences, "page")) ?? preferences;
  };
  void load();

  /** One change at a time, in the order they were made, so an older one never wins. */
  let saving: Promise<void> = Promise.resolve();
  function save(change: Partial<Settings> | (() => Partial<Settings>)) {
    saving = saving.then(async () => {
      await attempt(() => api.changeSettings(typeof change === "function" ? change() : change));
      await load();
    });
  }
  const watch = (drive: Drive, watched: boolean) => save({ watch: { [drive.mount]: watched } });
  const levels = $derived([...(preferences?.warn_at ?? [])].sort((a, b) => b - a));
  const setLevel = (index: number, value: number) =>
    save(() => ({ warn_at: levels.map((level, at) => (at === index ? value : level)) }));
  const app = $derived(session.overview?.app);
  /** What the app is doing about a new version. */
  let updating = $state<"checking" | "installing" | null>(null);
  async function update() {
    updating = app?.update ? "installing" : "checking";
    await attempt(app?.update ? api.installUpdate : api.checkForUpdate);
    updating = null;
  }
  const AGENTS = [
    { id: "copy", label: "Copy the question", what: "Paste it into any agent." },
    { id: "t3", label: "T3 Code", what: "Opens a new chat with the question filled in." },
    {
      id: "copilot",
      label: "GitHub Copilot app",
      what: "Opens a new session with the question filled in.",
    },
  ] as const;
</script>

<h1>Settings</h1>
{#if preferences}
  <section class="card">
    <h2>Warnings</h2>
    {#each levels as level, index (index)}
      <label class="line">
        <span>{index === 0 ? "Warn when this much is free" : "Warn again at"}</span>
        <span>
          <input
            type="number"
            min="1"
            max="90"
            value={level}
            onchange={(event) => setLevel(index, event.currentTarget.valueAsNumber)}
          /> %
        </span>
      </label>
    {/each}
    <h3>Drives to watch</h3>
    {#each session.overview?.drives ?? [] as drive (drive.mount)}
      <label class="line">
        <span>
          {drive.name}{#if drive.kind === "backup"}<span class="soft"> · backups</span>{/if}
        </span>
        <input
          type="checkbox"
          checked={drive.watched}
          onchange={(event) => watch(drive, event.currentTarget.checked)}
        />
      </label>
    {/each}
  </section>

  <section class="card">
    <h2>Scans</h2>
    <label class="line">
      <span>Scan watched drives in the background</span>
      <select
        value={preferences.schedule}
        onchange={(event) => save({ schedule: event.currentTarget.value as Settings["schedule"] })}
      >
        <option value="daily">Every day</option>
        <option value="weekly">Every week</option>
        <option value="off">Never</option>
      </select>
    </label>
    {#if session.overview && !session.overview.windows}
      <div class="line">
        <span>
          Full Disk Access
          <span class="soft">
            {session.overview.full_access
              ? "is on"
              : "is off, so your documents, photos, mail and Trash are missing from scans"}
          </span>
        </span>
        {#if !session.overview.full_access}
          <button onclick={() => attempt(api.openPrivacySettings)}>Open System Settings</button>
        {/if}
      </div>
    {/if}
  </section>

  <section class="card">
    <h2>Agents</h2>
    <p class="soft">What "Ask an agent" does:</p>
    {#each AGENTS as agent (agent.id)}
      <label class="line choice">
        <input
          type="radio"
          name="agent"
          checked={preferences.ask_with === agent.id}
          onchange={() => save({ ask_with: agent.id })}
        />
        <span>{agent.label} <span class="soft">{agent.what}</span></span>
      </label>
    {/each}
    {#if preferences.ask_with === "t3"}
      <label class="line">
        <span>Repository of the T3 project <span class="soft">leave empty for none</span></span>
        <input
          type="text"
          placeholder="owner/name"
          value={preferences.t3_repository}
          onchange={(event) => save({ t3_repository: event.currentTarget.value.trim() })}
        />
      </label>
    {/if}
    <div class="line">
      <span>
        The <code>litterbox</code> command
        <span class="soft">
          {preferences.command
            ? `is installed at ${preferences.command}`
            : "lets agents read scans, leave notes and prepare a clean-up"}
        </span>
      </span>
      <button onclick={() => attempt(api.installCommand).then(load)}>
        {preferences.command ? "Install again" : "Install"}
      </button>
    </div>
    <label class="line">
      <span>
        Agents may clear safe items
        <span class="soft">Without this, they can only tick items for you to review.</span>
      </span>
      <input
        type="checkbox"
        checked={preferences.agents_may_clean}
        onchange={(event) => save({ agents_may_clean: event.currentTarget.checked })}
      />
    </label>
  </section>

  <section class="card">
    <h2>App</h2>
    <label class="line">
      <span>Open when the computer starts</span>
      <input
        type="checkbox"
        checked={preferences.start_at_login}
        onchange={(event) => {
          const enabled = event.currentTarget.checked;
          void attempt(() => api.setStartAtLogin(enabled)).then(load);
        }}
      />
    </label>
    <label class="line">
      <span>
        Update automatically
        <span class="soft">Installs new versions while LitterBox is closed and idle.</span>
      </span>
      <input
        type="checkbox"
        checked={preferences.update_automatically}
        onchange={(event) => save({ update_automatically: event.currentTarget.checked })}
      />
    </label>
    {#if app}
      <div class="line">
        <span>
          LitterBox {app.version}
          <span class="soft">
            {#if app.update}
              {app.update} is available
            {:else if app.checked?.error}
              {app.checked.error}
            {:else if app.checked}
              is the newest version, checked {age(app.checked.at)}
            {/if}
          </span>
        </span>
        <button disabled={updating !== null} onclick={update}>
          {#if updating === "installing"}
            Installing…
          {:else if updating === "checking"}
            Checking…
          {:else}
            {app.update ? "Update and restart" : "Check for updates"}
          {/if}
        </button>
      </div>
    {/if}
  </section>
{/if}

<style>
  .card {
    padding: 14px 16px;
    display: grid;
    gap: 4px;
  }
  h3 {
    padding-top: 8px;
    font-size: 12px;
    color: var(--soft);
  }
  .line {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 16px;
    min-height: 30px;
  }
  .choice {
    justify-content: flex-start;
    gap: 9px;
  }
  input[type="number"] {
    width: 52px;
    text-align: right;
  }
  input[type="text"] {
    width: 220px;
  }
  input[type="number"],
  input[type="text"],
  select {
    padding: 4px 7px;
    border: 1px solid var(--line);
    border-radius: 6px;
    background: var(--surface);
  }
  button {
    white-space: nowrap;
  }
</style>
