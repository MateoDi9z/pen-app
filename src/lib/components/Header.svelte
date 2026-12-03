<script lang="ts">
  import { store } from '../store.svelte'

  const d = $derived(store.view?.drive)
  const pill = $derived(
    !d ? '' :
    d.status === 'connected' ? `● ${d.name} conectado` :
    d.status === 'disconnected' ? `○ ${d.name} no está conectado` :
    `No encuentro ${d.root} en ${d.name}`,
  )
</script>

<header>
  <strong>PENAPP</strong>
  <span class="pill" class:ok={d?.status === 'connected'}>{pill}</span>
  <button onclick={() => (store.dialog = { kind: 'project', id: null })}>+ Proyecto</button>
  <button onclick={() => (store.dialog = { kind: 'settings' })} aria-label="Ajustes">⚙</button>
</header>

<style>
  header { display: flex; align-items: center; gap: 8px; padding: 8px 16px; border-bottom: 1px solid var(--border); }
  strong { flex: 1; }
  .pill { color: var(--muted); }
  .pill.ok { color: var(--ok); }
</style>
