<script lang="ts">
  import { enqueue, type Conflict, type Kind } from '../api'
  import { keyOf, refresh, repoLabel, store } from '../store.svelte'
  import Modal from './Modal.svelte'

  let { project, repo }: { project: string; repo: string } = $props()

  const res = $derived(store.lastResult[keyOf({ project, repo })])
  const list: Conflict[] = $derived(res?.type === 'conflicts' ? res.conflicts : [])
  const close = () => (store.dialog = null)
  let error = $state('')

  const same = (a: Kind | null, b: Kind | null) => JSON.stringify(a) === JSON.stringify(b)
  function estado(base: Kind | null, side: Kind | null) {
    if (same(side, base)) return 'sin cambios'
    if (!side) return 'borrado'
    return base ? 'cambió' : 'nuevo'
  }

  async function useMac() {
    try {
      await enqueue({ return: { use_mac: true } }, project, [repo])
      close()
      refresh()
    } catch (e) {
      error = String(e)
    }
  }
</script>

<Modal title="Conflictos en {repoLabel({ project, repo })}" onclose={close}>
  <p>Estos archivos cambiaron en los dos lados desde la última vez. No se pisó nada.</p>
  <ul>
    {#each list.slice(0, 200) as c (c.path)}
      <li>
        <span class="path">{c.path}</span>
        <span class="muted">Equipo: {estado(c.base, c.mac)} · pendrive: {estado(c.base, c.drive)}</span>
      </li>
    {/each}
  </ul>
  {#if list.length > 200}<p class="muted">y {list.length - 200} más</p>{/if}
  <p class="muted">Se guarda una copia de lo del pendrive en .penapp/conflictos</p>
  {#if error}<p class="err">{error}</p>{/if}
  {#snippet footer()}
    <button onclick={close}>Cancelar</button>
    <button class="primary" onclick={useMac}>Usar la versión del equipo</button>
  {/snippet}
</Modal>

<style>
  ul { margin: 0; padding: 0; list-style: none; display: flex; flex-direction: column; gap: 8px; }
  li { display: flex; flex-direction: column; user-select: text; }
  .path { word-break: break-all; }
</style>
