<script lang="ts">
  import { ask } from '@tauri-apps/plugin-dialog'
  import { listWorktrees, removeWorktree, type Worktree } from '../api'
  import { refresh, repoLabel, store } from '../store.svelte'
  import Modal from './Modal.svelte'

  let { project, repo, mac }: { project: string; repo: string; mac: boolean } = $props()
  const close = () => (store.dialog = null)
  let list = $state<Worktree[] | null>(null)
  let error = $state('')
  let busy = $state('')

  const load = () => listWorktrees(project, repo, mac).then((l) => (list = l)).catch((e) => (error = String(e)))
  load()

  async function remove(w: Worktree) {
    const msg = w.missing
      ? `La carpeta ${w.path} ya no existe: se borra solo el registro.`
      : `Se borra ${w.path} con todos sus cambios sin commitear. La rama${w.branch ? ` ${w.branch}` : ''} queda en el repo.`
    if (!(await ask(msg, { title: 'Borrar worktree', kind: 'warning', okLabel: 'Borrar', cancelLabel: 'Cancelar' }))) return
    busy = w.path
    error = ''
    try {
      await removeWorktree(project, repo, mac, w.path)
      await load()
      refresh()
    } catch (e) {
      error = String(e)
    } finally {
      busy = ''
    }
  }
</script>

<Modal title="Worktrees de {repoLabel({ project, repo })}" onclose={close}>
  {#if list === null && !error}
    <p class="muted">Buscando…</p>
  {:else if list?.length === 0}
    <p class="muted">No tiene worktrees.</p>
  {:else if list}
    <ul>
      {#each list as w (w.path)}
        <li>
          <span class="info">
            <span class="path" title={w.path}>{w.path}</span>
            <span class="muted">{w.branch ?? 'sin rama'}{w.missing ? ' · carpeta borrada' : ''}</span>
          </span>
          <button disabled={!!busy} onclick={() => remove(w)}>{busy === w.path ? 'Borrando…' : 'Borrar'}</button>
        </li>
      {/each}
    </ul>
  {/if}
  {#if error}<p class="err">{error}</p>{/if}
  {#snippet footer()}
    <button onclick={close}>Cerrar</button>
  {/snippet}
</Modal>

<style>
  ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 8px; }
  li { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  .info { display: flex; flex-direction: column; min-width: 0; }
  .path { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .muted { color: var(--muted); font-size: 12px; }
</style>
