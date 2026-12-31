<script lang="ts">
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { STUDIO_MANUAL_DOWNLOAD_URL, type StudioUpdateOutcome } from "#lib/services/studio.js";

  type Blocker = "generation" | "codeTask" | "import" | "engineInstall" | "modelStart" | null;

  interface Props {
    update: StudioUpdateOutcome;
    blocker: Blocker;
    installing: boolean;
    error: string | null;
    install: () => void;
    /** "Later": only the banner offers it; Settings keeps the install reachable. */
    later?: () => void;
    testid: string;
  }

  let { update, blocker, installing, error, install, later, testid }: Props = $props();

  const blockerText = $derived(
    blocker === "generation"
      ? i18n.t.settings.studioUpdateBusyGeneration
      : blocker === "codeTask"
        ? i18n.t.settings.studioUpdateBusyCodeTask
        : blocker === "import"
          ? i18n.t.settings.studioUpdateBusyImport
          : blocker === "engineInstall"
            ? i18n.t.settings.studioUpdateBusyEngineInstall
            : blocker === "modelStart"
              ? i18n.t.settings.studioUpdateBusyModelStart
              : undefined,
  );
</script>

{#if update.status === "ready_to_install" || update.status === "fallback_manual" || update.status === "check_failed"}
  <div
    role={error ? "alert" : "status"}
    data-testid={testid}
    data-update-status={update.status}
    class="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-primary/40 bg-primary/10 px-4 py-2.5 text-xs"
  >
    <div class="flex flex-wrap items-center gap-2">
      {#if update.status === "ready_to_install"}
        <span class="font-medium">
          {i18n.t.settings.studioUpdateReady.replace("{version}", update.version)}
        </span>
      {:else}
        {#if error}
          <span class="font-medium">{i18n.t.settings.studioUpdateInstallFailed} {error}</span>
        {:else if update.status === "check_failed"}
          <span class="font-medium">{i18n.t.settings.studioUpdateCheckFailed} {update.reason}</span>
        {:else}
          {#if update.version}
            <span class="font-medium">
              {i18n.t.settings.studioUpdateBanner.replace("{version}", update.version)}
            </span>
          {/if}
          <span data-testid="studio-update-reason">{update.reason}</span>
        {/if}
        <a
          href={(update.status === "fallback_manual" && update.download_url) || STUDIO_MANUAL_DOWNLOAD_URL}
          target="_blank"
          rel="noopener noreferrer"
          class="font-semibold text-primary underline underline-offset-2"
        >
          {i18n.t.settings.studioUpdateLink}
        </a>
      {/if}
    </div>
    <div class="flex items-center gap-2">
      {#if update.status === "ready_to_install"}
        <span title={blockerText}>
          <button
            type="button"
            data-testid="studio-update-install"
            disabled={blocker !== null || installing}
            aria-describedby={blockerText ? `${testid}-blocker` : undefined}
            onclick={install}
            class="rounded bg-primary px-2.5 py-0.5 text-[11px] font-semibold text-primary-foreground disabled:cursor-not-allowed disabled:opacity-50"
          >
            {installing ? i18n.t.settings.studioUpdateInstalling : i18n.t.settings.studioUpdateInstall}
          </button>
        </span>
        {#if blockerText}
          <span id={`${testid}-blocker`} class="text-muted-foreground">{blockerText}</span>
        {/if}
      {/if}
      {#if later}
        <button
          type="button"
          data-testid="studio-update-later"
          onclick={later}
          class="rounded border px-2 py-0.5 text-[11px] hover:bg-background/60"
        >
          {i18n.t.settings.studioUpdateLater}
        </button>
      {/if}
    </div>
  </div>
{/if}
