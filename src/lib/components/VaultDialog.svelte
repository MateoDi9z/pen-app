<script lang="ts">
  import { ask } from '@tauri-apps/plugin-dialog'
  import { restoreProject, retryVaultOp } from '../api'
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

  async function retry(id: string) {
    busy = id
    error = ''
    try {
      await retryVaultOp(id)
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
        {#if z.has_zip}<span class="muted">{humanBytes(z.size)}</span>{/if}
        {#if z.pending}
          <button disabled={busy !== null} onclick={() => retry(z.id)}>{busy === z.id ? 'Reintentando…' : 'Reintentar'}</button>
        {:else}
          <button disabled={busy !== null} onclick={() => restore(z.id, z.name)}>{busy === z.id ? 'Restaurando…' : 'Restaurar'}</button>
        {/if}
      </div>
      {#if z.pending}
        <p class="muted">
          {z.pending === 'archivar' ? 'Un archivado quedó a medias' : 'Una restauración quedó a medias'}: los datos siguen en {z.pending_path}.
          Reintentar lo completa o, si no puede, deja todo donde estaba sin borrar nada.
        </p>
      {/if}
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
