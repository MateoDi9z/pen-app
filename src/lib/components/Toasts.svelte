<script lang="ts">
  import { dismissNotice, store } from '../store.svelte'
</script>

{#if store.notices.length}
  <div class="toasts">
    {#each store.notices as n, i (i)}
      <div class="toast" class:ok={n.startsWith('✓')}>
        <span>{n}</span>
        <button class="link" onclick={() => dismissNotice(i)} aria-label="Cerrar">✕</button>
      </div>
    {/each}
  </div>
{/if}

<style>
  .toasts { position: absolute; right: 16px; bottom: calc(100% + 8px); z-index: 20; display: flex; flex-direction: column; gap: 8px; max-width: 360px; }
  .toast { display: flex; gap: 8px; justify-content: space-between; background: var(--surface); border: 1px solid var(--border); border-radius: 8px; padding: 8px 16px; }
  .toast.ok { border-left: 3px solid var(--ok); }
</style>
