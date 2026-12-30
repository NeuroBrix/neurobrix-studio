<script lang="ts">
  import { i18n } from "#lib/i18n/index.svelte.js";
  import type { EngineAvailability } from "#lib/services/engine-discovery.js";

  interface Props {
    availability: EngineAvailability;
    refresh: () => void;
  }

  let { availability, refresh }: Props = $props();
</script>

{#if availability.state === "compatible"}
  <p>{i18n.t.engineStatus.ready.replace("{version}", availability.engine_version)}</p>
{:else if availability.state === "incompatible"}
  <p>
    {i18n.t.engineStatus.incompatible
      .replace("{version}", availability.engine_version)
      .replace("{range}", availability.supported_range)}
  </p>
{:else if availability.state === "absent"}
  <p>{i18n.t.engineStatus.absent}</p>
{:else if availability.state === "unsupported"}
  <p>{availability.reason}</p>
{:else if availability.state === "unavailable"}
  <p>{i18n.t.engineStatus.unavailable.replace("{reason}", availability.reason)}</p>
  <button type="button" onclick={refresh}>{i18n.t.engineStatus.checkAgain}</button>
{:else}
  <p>{i18n.t.engineStatus.unrecognized.replace("{reason}", availability.reason)}</p>
  <button type="button" onclick={refresh}>{i18n.t.engineStatus.checkAgain}</button>
{/if}
