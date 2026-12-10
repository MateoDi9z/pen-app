<script lang="ts">
  import { ask } from '@tauri-apps/plugin-dialog'
  import { restoreProject } from '../api'
  import { humanBytes } from '../format'
  import { refresh, store } from '../store.svelte'
  import Modal from './Modal.svelte'

  const close = () => (store.dialog = null)
  let busy = $state<string | null>(null)
  let error = $state('')

  async function restore(id: string, name: string) {
    if (!(await ask(`${name} vuelve al pendrive y el ZIP se retira recién cuando todo quedó verificado.`, { kind: 'warning' }))) return
    busy = id
    error = ''
    try {
      await restoreProject(id)
    } catch (e) {
      error = String(e)
    } finally {
      busy = null
      refresh()
    }
  }
</script>

<Modal title="Vault" onclose={close}>
  {#if store.view?.vault.length}
    {#each store.view.vault as z (z.id)}
      <div class="row">
        <span class="grow">{z.name}</span>
        <span class="muted">{humanBytes(z.size)}</span>
        <button disabled={busy !== null} onclick={() => restore(z.id, z.name)}>{busy === z.id ? 'Restaurando…' : 'Restaurar'}</button>
      </div>
    {/each}
  {:else}
    <p class="muted">No hay proyectos archivados.</p>
  {/if}
  {#if error}<p class="err">{error}</p>{/if}
  {#snippet footer()}
    <button class="primary" onclick={close}>Cerrar</button>
  {/snippet}
</Modal>

<style>
  .row { display: flex; align-items: center; gap: 8px; }
  .grow { flex: 1; }
</style>
