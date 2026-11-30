<script lang="ts">
  import "./layout.css";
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
      ? "Page not found"
      : page.error
        ? "Unable to open page"
        : activePage
          ? navLabel(activePage.href)
          : undefined,
  );
  const title = $derived(pageName ? `${pageName} · ${appName}` : appName);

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
  <header class="min-w-0 border-b bg-sidebar p-4 text-sidebar-foreground md:border-e md:border-b-0">
    <p class="mb-5 break-words text-lg font-semibold">{appName}</p>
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
  </header>

  <main id="main-content" tabindex="-1" class="flex min-w-0 flex-col space-y-6 p-6 md:p-8">
    {#if titleError}
      <p role="alert" class="rounded-md border border-destructive p-3 text-sm">
        The window title could not be updated. Reopen Studio to try again.
      </p>
    {/if}
    {@render children()}
  </main>
</div>

<HubDownloadModal />
