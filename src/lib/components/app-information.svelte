<script lang="ts">
  import { onMount } from "svelte";
  import { Button } from "#lib/components/ui/button/index.js";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { AppInfoResource } from "#lib/states/app-info.svelte.js";
  import { studio } from "#lib/states/studio.svelte.js";

  const info = new AppInfoResource();

  onMount(() => {
    void info.load();
    return () => info.dispose();
  });
</script>

<section aria-labelledby="app-information-heading" class="max-w-xl space-y-5 rounded-lg border p-5">
  <div class="space-y-1">
    <h2 id="app-information-heading" class="text-lg font-semibold">{i18n.t.appInfo.heading}</h2>
    <p class="text-sm text-muted-foreground">{i18n.t.appInfo.subtitle}</p>
  </div>

  <div role="status" aria-live="polite" class="text-sm text-muted-foreground">
    {#if info.isLoading}
      {info.data ? i18n.t.appInfo.refreshing : i18n.t.appInfo.loading}
    {:else if info.data && !info.error}
      {i18n.t.appInfo.loaded}
    {/if}
  </div>

  {#if info.data}
    <dl class="space-y-3 text-sm">
      <div class="grid gap-1 sm:grid-cols-[10rem_minmax(0,1fr)]">
        <dt class="text-muted-foreground">{i18n.t.appInfo.version}</dt>
        <dd class="break-words font-medium" data-testid="app-version">{info.data.version}</dd>
      </div>
      <div class="grid gap-1 sm:grid-cols-[10rem_minmax(0,1fr)]">
        <dt class="text-muted-foreground">{i18n.t.appInfo.os}</dt>
        <dd class="break-words font-medium" data-testid="app-os">{info.data.os}</dd>
      </div>
      <div class="grid gap-1 sm:grid-cols-[10rem_minmax(0,1fr)]">
        <dt class="text-muted-foreground">{i18n.t.appInfo.architecture}</dt>
        <dd class="break-words font-medium" data-testid="app-architecture">
          {info.data.architecture}
        </dd>
      </div>
    </dl>
  {/if}

  {#if studio.studioReleaseCheck?.updateAvailable && studio.studioReleaseCheck.latestVersion}
    <div
      role="status"
      data-testid="app-info-studio-update"
      class="flex flex-wrap items-center justify-between gap-2 rounded-md border border-primary/40 bg-primary/10 p-3 text-xs"
    >
      <span class="font-medium">
        {i18n.t.settings.studioUpdateBanner.replace(
          "{version}",
          studio.studioReleaseCheck.latestVersion,
        )}
      </span>
      <a
        href={studio.studioReleaseCheck.downloadUrl || "https://neurobrix.org/studio"}
        target="_blank"
        rel="noopener noreferrer"
        class="font-medium text-primary underline underline-offset-2"
      >
        {i18n.t.settings.studioUpdateLink}
      </a>
    </div>
  {/if}

  {#if info.error}
    <div role="alert" class="space-y-2 rounded-md border p-3 text-sm">
      <p>{info.error.message}</p>
      {#if info.data}
        <p class="text-muted-foreground">{i18n.t.appInfo.lastResult}</p>
      {/if}
    </div>
  {/if}

  {#if info.error?.code !== "unavailable"}
    <Button variant="outline" disabled={info.isLoading} onclick={() => info.load()}>
      {info.error ? i18n.t.appInfo.tryAgain : i18n.t.appInfo.refresh}
    </Button>
  {/if}
</section>
