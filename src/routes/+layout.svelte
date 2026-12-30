<script lang="ts">
  import AccountAvatar from "#lib/components/account-avatar.svelte";
  import EngineMaintenanceNotice from "#lib/components/engine-maintenance-notice.svelte";
  import "./layout.css";
  import { Loader2, Lock, LogIn, LogOut, UserPlus } from "@lucide/svelte";
  import { onMount, type Snippet } from "svelte";
  import HubDownloadModal from "#lib/components/hub-download-modal.svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { appName, destinations } from "#lib/navigation.js";
  import { WindowTitle } from "#lib/services/window-title.js";
  import { studio } from "#lib/states/studio.svelte.js";
  import { resolve } from "$app/paths";
  import { page } from "$app/state";

  let { children }: { children: Snippet } = $props();
  const windowTitle = new WindowTitle();
  let titleError = $state(false);
  const activePage = $derived(
    page.error ? undefined : destinations.find((item) => item.href === page.route.id),
  );

  function navLabel(href: (typeof destinations)[number]["href"]): string {
    switch (href) {
      case "/workspace":
        return i18n.t.nav.workspace;
      case "/models":
        return i18n.t.nav.models;
      case "/history":
        return i18n.t.nav.history;
      case "/settings":
        return i18n.t.nav.settings;
    }
  }

  const pageName = $derived(
    page.status === 404
      ? i18n.t.errorPage.notFoundTitle
      : page.error
        ? i18n.t.errorPage.genericTitle
        : activePage
          ? navLabel(activePage.href)
          : undefined,
  );
  const title = $derived(pageName ? `${pageName} · ${appName}` : appName);

  const signedInUser = $derived(
    studio.authStatus.state === "signed_in" ? studio.authStatus.user : null,
  );

  onMount(() => {
    void studio.init();
  });

  $effect(() => {
    let current = true;
    titleError = false;
    windowTitle.update(title).catch((error: unknown) => {
      console.error("Could not update the native window title", error);
      if (current) titleError = true;
    });
    return () => {
      current = false;
    };
  });
</script>

<svelte:head>
  <title>{title}</title>
</svelte:head>

<a
  href="#main-content"
  class="sr-only z-10 rounded-md bg-background p-3 text-foreground focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:outline-2 focus:outline-offset-2 focus:outline-ring"
  >{i18n.t.nav.skipToContent}</a
>

<div dir={i18n.dir} class="grid min-h-svh md:grid-cols-[14rem_minmax(0,1fr)]">
  <header
    class="flex min-w-0 flex-col justify-between border-b bg-sidebar p-4 text-sidebar-foreground md:sticky md:top-0 md:h-svh md:overflow-y-auto md:border-e md:border-b-0"
  >
    <div>
      <div class="mb-5 flex items-center gap-2.5">
        <img src="/studio-logo.png" alt="" class="size-7 shrink-0 rounded-md">
        <p class="min-w-0 break-words text-lg font-semibold">{appName}</p>
      </div>
      <nav aria-label="Studio" data-sveltekit-reset="false">
        <ul class="grid grid-cols-2 gap-2 md:grid-cols-1">
          {#each destinations as destination (destination.href)}
            <li class="min-w-0">
              <a
                href={resolve(destination.href)}
                aria-current={activePage === destination ? "page" : undefined}
                class="block rounded-md border-2 border-transparent px-3 py-2 break-words hover:bg-sidebar-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring aria-[current=page]:border-sidebar-primary aria-[current=page]:bg-sidebar-accent aria-[current=page]:font-semibold"
                >{navLabel(destination.href)}</a
              >
            </li>
          {/each}
        </ul>
      </nav>
    </div>

    <!-- Bottom-left account / Sign in panel (Enterprise Hub Auth) -->
    <div class="mt-6 border-t border-sidebar-border pt-3">
      {#if signedInUser}
        <div class="flex items-center gap-2.5">
          <AccountAvatar user={signedInUser} />
          <div class="min-w-0 flex-1">
            <p class="truncate text-xs font-semibold">
              {signedInUser.name || signedInUser.username || i18n.t.auth.signedInAs}
            </p>
            {#if signedInUser.email}
              <p class="truncate text-[11px] text-muted-foreground">{signedInUser.email}</p>
            {/if}
          </div>
        </div>
        <button
          type="button"
          onclick={() => void studio.signOut()}
          class="mt-2.5 flex w-full items-center justify-center gap-1.5 rounded-md border border-sidebar-border px-2.5 py-1.5 text-xs font-medium hover:bg-sidebar-accent"
        >
          <LogOut class="size-3.5" />
          {i18n.t.auth.signOut}
        </button>
        {#if studio.authError}
          <p role="alert" class="mt-2 text-[11px] text-destructive">
            {studio.authError}
          </p>
        {/if}
      {:else}
        <button
          type="button"
          disabled={studio.authSigningIn}
          onclick={() => studio.signIn("login")}
          class="flex w-full items-center justify-center gap-2 rounded-md bg-sidebar-primary px-3 py-2 text-xs font-semibold text-sidebar-primary-foreground transition hover:opacity-90 disabled:opacity-60"
        >
          {#if studio.authSigningIn}
            <Loader2 class="size-3.5 animate-spin" />
          {:else}
            <LogIn class="size-3.5" />
          {/if}
          {i18n.t.auth.signIn}
        </button>
      {/if}
    </div>
  </header>

  <main id="main-content" tabindex="-1" class="flex min-w-0 flex-col space-y-6 p-6 md:p-8">
    {#if studio.studioReleaseCheck?.updateAvailable && studio.studioReleaseCheck.latestVersion && !studio.studioUpdateDismissed}
      <div
        role="status"
        data-testid="studio-update-banner"
        class="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-primary/40 bg-primary/10 px-4 py-2.5 text-xs"
      >
        <div class="flex flex-wrap items-center gap-2">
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
            class="font-semibold text-primary underline underline-offset-2"
          >
            {i18n.t.settings.studioUpdateLink}
          </a>
        </div>
        <button
          type="button"
          onclick={() => studio.dismissStudioUpdate()}
          class="rounded border px-2 py-0.5 text-[11px] hover:bg-background/60"
        >
          {i18n.t.settings.engineNoticeDismiss}
        </button>
      </div>
    {/if}

    {#if studio.engineMaintenance}
      <EngineMaintenanceNotice
        notice={studio.engineMaintenance}
        dismiss={() => studio.dismissEngineMaintenance()}
      />
    {/if}

    {#if titleError}
      <p role="alert" class="rounded-md border border-destructive p-3 text-sm">
        {i18n.t.errorPage.windowTitleError}
      </p>
    {/if}

    {#if studio.isAuthGateActive}
      <section
        class="mx-auto my-auto flex w-full max-w-md flex-col items-center rounded-2xl border bg-card p-8 text-center shadow-sm"
      >
        <div
          class="mb-4 flex size-12 items-center justify-center rounded-full bg-primary/10 text-primary"
        >
          <Lock class="size-6" />
        </div>
        <h1 class="text-2xl font-semibold tracking-tight">{i18n.t.auth.gateTitle}</h1>
        <p class="mt-2 text-sm text-muted-foreground">{i18n.t.auth.gateSubtitle}</p>

        {#if studio.authError}
          <p
            role="alert"
            class="mt-4 w-full rounded-lg border border-destructive/40 bg-destructive/10 p-3 text-xs text-destructive"
          >
            {studio.authError}
          </p>
        {/if}

        {#if studio.authSigningIn}
          <div class="mt-6 flex flex-col items-center gap-3">
            <div class="flex items-center gap-2 text-sm font-medium">
              <Loader2 class="size-4 animate-spin text-primary" />
              <span>{i18n.t.auth.waitingForBrowser}</span>
            </div>
            <button
              type="button"
              onclick={() => studio.cancelSignIn()}
              class="rounded-md border px-4 py-1.5 text-xs font-medium hover:bg-accent"
            >
              {i18n.t.auth.cancelSignIn}
            </button>
          </div>
        {:else}
          <div class="mt-6 flex w-full flex-col gap-2.5">
            <button
              type="button"
              onclick={() => studio.signIn("login")}
              class="inline-flex w-full items-center justify-center gap-2 rounded-lg bg-primary px-4 py-2.5 text-sm font-semibold text-primary-foreground transition hover:opacity-90"
            >
              <LogIn class="size-4" />
              {i18n.t.auth.signIn}
            </button>
            <button
              type="button"
              onclick={() => studio.signIn("register")}
              class="inline-flex w-full items-center justify-center gap-2 rounded-lg border px-4 py-2.5 text-sm font-medium transition hover:bg-accent"
            >
              <UserPlus class="size-4" />
              {i18n.t.auth.createAccount}
            </button>
          </div>
        {/if}

        <p class="mt-5 text-[11px] text-muted-foreground">{i18n.t.auth.gateProvidersNote}</p>
      </section>
    {:else}
      {@render children()}
    {/if}
  </main>
</div>

<HubDownloadModal />
