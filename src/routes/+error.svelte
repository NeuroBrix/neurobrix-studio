<script lang="ts">
  import { Button } from "#lib/components/ui/button/index.js";
  import { i18n } from "#lib/i18n/index.svelte.js";
  import { resolve } from "$app/paths";
  import { page } from "$app/state";
</script>

<h1 class="text-3xl font-semibold tracking-tight">
  {page.status === 404 ? i18n.t.errorPage.notFoundTitle : i18n.t.errorPage.genericTitle}
</h1>
<p class="max-w-prose text-muted-foreground">
  {page.status === 404 ? i18n.t.errorPage.notFoundBody : i18n.t.errorPage.genericBody}
</p>
<Button href={resolve("/workspace")}>{i18n.t.errorPage.returnToWorkspace}</Button>
