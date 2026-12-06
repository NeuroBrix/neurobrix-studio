<script lang="ts">
  import { i18n } from "#lib/i18n/index.svelte.js";
  import {
    accountInitials,
    HUB_ORIGIN,
    type HubUser,
    safeAvatarUrl,
  } from "#lib/services/studio.js";

  let {
    user,
    size = "md",
    hubOrigin = HUB_ORIGIN,
  }: { user: HubUser; size?: "sm" | "md" | "lg"; hubOrigin?: string } = $props();

  const safeUrl = $derived(safeAvatarUrl(user.avatarUrl, hubOrigin));

  /** The picture that failed to load, reset automatically whenever the URL changes. */
  let failedUrl = $state<string | null>(null);

  $effect(() => {
    void safeUrl;
    failedUrl = null;
  });

  const label = $derived(user.name || user.username || user.email || i18n.t.auth.avatarAlt);
  const picture = $derived(safeUrl && safeUrl !== failedUrl ? safeUrl : null);
  const initials = $derived(accountInitials(user));

  /** One hue per account, read from its id, on a disc dark enough for white letters. */
  const hue = $derived(Array.from(user.id).reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 360, 7));

  const sizeClass = $derived(
    size === "lg" ? "size-12 text-base" : size === "sm" ? "size-7 text-[11px]" : "size-8 text-xs",
  );
</script>

{#if picture}
  <img
    src={picture}
    alt={label}
    class="{sizeClass} shrink-0 rounded-full border border-border bg-muted object-cover"
    onerror={() => {
      failedUrl = picture;
    }}
  >
{:else}
  <div
    data-testid="account-initials"
    role="img"
    aria-label={label}
    class="flex {sizeClass} shrink-0 items-center justify-center rounded-full border border-border/40 font-semibold text-white"
    style="background-color: hsl({hue} 55% 36%)"
  >
    {initials}
  </div>
{/if}
