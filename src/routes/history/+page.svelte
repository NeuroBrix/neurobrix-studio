<script lang="ts">
  import { FolderPlus, Trash2 } from "@lucide/svelte";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { studio } from "#lib/states/studio.svelte.js";
  import { goto } from "$app/navigation";
  import { resolve } from "$app/paths";

  let projectName = $state("");
  let projectPath = $state("");

  async function openSession(id: string): Promise<void> {
    await studio.openConversation(id);
    await goto(resolve("/workspace"));
  }

  async function handleCreateProject(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!projectName.trim()) return;
    await studio.createProject(projectName.trim(), projectPath.trim());
    projectName = "";
    projectPath = "";
  }
</script>

<section class="space-y-8">
  <div>
    <h1 class="text-3xl font-semibold tracking-tight">{i18n.t.history.title}</h1>
    <p class="mt-1 text-sm text-muted-foreground">{i18n.t.history.subtitle}</p>
  </div>

  <!-- Saved sessions -->
  <div class="space-y-3">
    {#if studio.history.length === 0}
      <p class="rounded-lg border bg-muted/20 p-4 text-sm text-muted-foreground">
        {i18n.t.history.empty}
      </p>
    {:else}
      <ul class="space-y-2">
        {#each studio.history as item (item.id)}
          <li
            class="flex flex-wrap items-center justify-between gap-3 rounded-xl border bg-background p-4"
          >
            <div class="min-w-0 flex-1">
              <p class="truncate font-medium">{item.title}</p>
              <p class="mt-0.5 text-xs text-muted-foreground">
                {item.modelSlug || "—"}
                · {i18n.familyLabel(item.family)} · {item.messageCount}
                {i18n.t.history.messagesCount}
              </p>
            </div>
            <div class="flex items-center gap-2">
              <button
                type="button"
                onclick={() => openSession(item.id)}
                class="rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90"
              >
                {i18n.t.history.open}
              </button>
              <button
                type="button"
                onclick={() => studio.removeConversation(item.id)}
                class="inline-flex items-center gap-1 rounded-md border px-2.5 py-1.5 text-xs text-destructive hover:bg-destructive/10"
                aria-label={i18n.t.history.delete}
              >
                <Trash2 class="size-3.5" />
                {i18n.t.history.delete}
              </button>
            </div>
          </li>
        {/each}
      </ul>
    {/if}
  </div>

  <!-- Projects & File-Based Memory (NEUROBRIX.md) -->
  <div class="space-y-4 border-t pt-6">
    <h2 class="text-xl font-semibold">{i18n.t.history.projectsHeading}</h2>

    <form
      onsubmit={handleCreateProject}
      class="grid gap-3 rounded-xl border bg-muted/15 p-4 md:grid-cols-[1fr_1fr_auto]"
    >
      <input
        type="text"
        bind:value={projectName}
        placeholder={i18n.t.history.projectNamePlaceholder}
        class="rounded-md border bg-background px-3 py-2 text-sm"
      >
      <input
        type="text"
        bind:value={projectPath}
        placeholder={i18n.t.history.projectPathPlaceholder}
        class="rounded-md border bg-background px-3 py-2 text-sm"
      >
      <button
        type="submit"
        disabled={!projectName.trim()}
        class="inline-flex items-center justify-center gap-1.5 rounded-md bg-primary px-4 py-2 text-sm font-medium text-primary-foreground hover:opacity-90 disabled:opacity-40"
      >
        <FolderPlus class="size-4" />
        {i18n.t.history.createProject}
      </button>
    </form>

    {#if studio.projects.length > 0}
      <div class="grid gap-3 md:grid-cols-2">
        {#each studio.projects as proj (proj.id)}
          <div class="rounded-xl border bg-background p-4">
            <p class="font-semibold">{proj.name}</p>
            <p class="mt-1 truncate font-mono text-xs text-muted-foreground">{proj.rootPath}</p>
          </div>
        {/each}
      </div>
    {/if}
  </div>
</section>
