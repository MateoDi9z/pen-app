<script lang="ts">
  import { ask } from '@tauri-apps/plugin-dialog'
  import { restoreProject, retryVaultOp } from '../api'
  import { humanBytes } from '../format'
  import { isVault, refresh, store, vaultId } from '../store.svelte'
  import Modal from './Modal.svelte'

  const close = () => (store.dialog = null)
  let error = $state('')
  // en la cola o en curso: el botón no se puede volver a tocar
  const queued = (id: string) => store.queue.some((j) => isVault(j) && vaultId(j) === id)

  /** Encola y cierra: el trabajo sigue en la cola de abajo. */
  async function run(op: Promise<void>) {
    error = ''
    try {
      await op
      close()
    } catch (e) {
      error = String(e)
    }
    refresh()
  }

  async function restore(id: string, name: string) {
    if (!(await ask(`${name} vuelve al pendrive y el ZIP se retira recién cuando todo quedó verificado.`, { kind: 'warning' }))) return
    run(restoreProject(id))
  }
</script>

<Modal title="Vault" onclose={close}>
  {#if store.view?.vault.length}
    {#each store.view.vault as z (z.id)}
      <div class="row">
        <span class="grow">{z.name}</span>
        {#if z.has_zip}<span class="muted">{humanBytes(z.size)}</span>{/if}
        {#if z.pending}
          <button disabled={queued(z.id)} onclick={() => run(retryVaultOp(z.id))}>{queued(z.id) ? 'En la cola…' : 'Reintentar'}</button>
        {:else}
          <button disabled={queued(z.id)} onclick={() => restore(z.id, z.name)}>{queued(z.id) ? 'En la cola…' : 'Restaurar'}</button>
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
