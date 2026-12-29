<script lang="ts">
  import { api, type ReportDetails } from "../lib/api";
  import { newId } from "../lib/model";
  import { notify } from "../lib/session.svelte";

  let dialog = $state<HTMLDialogElement | null>(null);
  let details = $state<ReportDetails | null>(null);
  let message = $state("");
  let replyTo = $state("");
  let withDiagnostics = $state(false);
  let sending = $state(false);
  let error = $state("");
  /** The same report keeps its number, so sending it again cannot make it arrive twice. */
  const ids: Record<string, string> = {};

  const about = $derived(
    details ? `LitterBox ${details.version} on ${details.system}` : "LitterBox",
  );
  /** Everything that is sent, as it is sent. */
  const contents = $derived(
    [
      about,
      replyTo.trim() && `Reply to: ${replyTo.trim()}`,
      message.trim(),
      withDiagnostics && details?.diagnostics,
    ]
      .filter(Boolean)
      .join("\n\n"),
  );

  export async function open() {
    error = "";
    // Without them nothing can be sent, and the app keeps them back while it updates.
    details = null;
    dialog?.showModal();
    try {
      details = await api.reportDetails();
    } catch (problem) {
      error = String(problem);
    }
  }
  async function send(event: SubmitEvent) {
    event.preventDefault();
    if (!details || sending) return;
    sending = true;
    error = "";
    try {
      await api.sendReport({
        id: (ids[contents] ??= newId()),
        message: message.trim(),
        reply_to: replyTo.trim(),
        diagnostics: withDiagnostics ? details.diagnostics : null,
      });
      message = "";
      withDiagnostics = false;
      dialog?.close();
      notify("Thank you. Your report was sent.");
    } catch (problem) {
      error = String(problem);
    } finally {
      sending = false;
    }
  }
  async function run(action: () => Promise<void>) {
    try {
      await action();
    } catch (problem) {
      error = String(problem);
    }
  }
</script>

<!-- Closing cannot stop a report that is on its way. -->
<dialog
  bind:this={dialog}
  aria-labelledby="report-title"
  oncancel={(event) => sending && event.preventDefault()}
>
  <form onsubmit={send}>
    <h2 id="report-title">Report a problem</h2>
    <fieldset disabled={sending}>
      <label>
        What happened, and what did you expect?
        <textarea bind:value={message} rows="5" maxlength="4000" required></textarea>
      </label>
      <label>
        <span>Your email <span class="soft">only if you want an answer</span></span>
        <input type="email" bind:value={replyTo} maxlength="254" />
      </label>
      <label class="check">
        <input type="checkbox" bind:checked={withDiagnostics} />
        <span>
          Add diagnostics
          <span class="soft">Drive sizes, settings and error numbers. No names or folders.</span>
        </span>
      </label>
      <div class="sent">
        <h3 id="report-contents">This is all that is sent</h3>
        <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
        <pre role="region" aria-labelledby="report-contents" tabindex="0">{contents}</pre>
      </div>
    </fieldset>
    <p class="soft">It goes to LitterBox's developer by email and is not public.</p>
    {#if error}
      <div class="bad" role="alert">
        <span>{error}</span>
        <span>
          You can also post it on GitHub, where everybody can read it. Your email and the
          diagnostics are not copied.
          <button
            type="button"
            class="link"
            onclick={() =>
              run(async () => {
                await api.copyText(`${about}\n\n${message.trim()}`);
                await api.openIssues();
              })}
          >
            Copy the report and open GitHub
          </button>
        </span>
      </div>
    {/if}
    <div class="buttons">
      <button type="button" disabled={sending} onclick={() => dialog?.close()}>Cancel</button>
      <button class="primary" disabled={sending || !details || !message.trim()}>
        {sending ? "Sending…" : "Send"}
      </button>
    </div>
  </form>
</dialog>

<style>
  dialog {
    width: 520px;
  }
  form,
  fieldset,
  label,
  .sent,
  .bad {
    display: grid;
    gap: 5px;
  }
  form,
  fieldset {
    gap: 14px;
  }
  fieldset {
    min-width: 0;
    margin: 0;
    padding: 0;
    border: 0;
  }
  .check {
    display: flex;
    align-items: baseline;
    gap: 9px;
  }
  textarea,
  input[type="email"] {
    padding: 6px 9px;
    border: 1px solid var(--line);
    border-radius: 7px;
    background: var(--page);
    resize: vertical;
  }
  h3 {
    font-size: 12px;
    color: var(--soft);
  }
  pre {
    max-height: 170px;
    margin: 0;
    padding: 9px 11px;
    overflow: auto;
    border-radius: 7px;
    background: var(--raised);
    font-size: 11.5px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    user-select: text;
    -webkit-user-select: text;
  }
  .bad {
    padding: 9px 12px;
    border: 1px solid var(--critical);
    border-radius: 8px;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
