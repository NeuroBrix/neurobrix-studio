<script lang="ts">
  import type { HubUser } from "#lib/services/studio.js";

  let { user }: { user: HubUser } = $props();

  /** The picture that failed to load, so a new URL is tried again. */
  let failedUrl = $state<string | null>(null);

  const label = $derived(user.name || user.username || user.email || "");
  const picture = $derived(user.avatarUrl && user.avatarUrl !== failedUrl ? user.avatarUrl : null);

  /** Up to two letters: the name's words, else the username's or the email's first letter. */
  const initials = $derived.by(() => {
    const words = (user.name ?? "").trim().split(/\s+/).filter(Boolean);
    if (words.length > 0) {
      return words
        .slice(0, 2)
        .map((w) => w[0])
        .join("")
        .toUpperCase();
    }
    const other = (user.username || user.email || "").trim();
    return other ? other[0].toUpperCase() : "?";
  });

  /** One hue per account, read from its id, on a disc dark enough for white letters. */
  const hue = $derived(Array.from(user.id).reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 360, 7));
</script>

{#if picture}
  <img
    src={picture}
    alt={label}
    class="size-8 shrink-0 rounded-full border border-sidebar-border object-cover"
    onerror={() => {
      failedUrl = picture;
    }}
  >
{:else}
  <div
    data-testid="account-initials"
    role="img"
    aria-label={label}
    class="flex size-8 shrink-0 items-center justify-center rounded-full text-xs font-semibold text-white"
    style="background-color: hsl({hue} 55% 40%)"
  >
    {initials}
  </div>
{/if}
