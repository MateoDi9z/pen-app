<script lang="ts">
  import { ask } from '@tauri-apps/plugin-dialog'
  import { resolveBoth } from '../api'
  import { refresh, repoLabel, store } from '../store.svelte'
  import Modal from './Modal.svelte'

  let { project, repo }: { project: string; repo: string } = $props()
  const close = () => (store.dialog = null)
  let error = $state('')

  async function pick(keepMac: boolean) {
    if (!keepMac && !(await ask('La copia local va a la Papelera.', { kind: 'warning' }))) return
    try {
      await resolveBoth(project, repo, keepMac)
      close()
      refresh()
    } catch (e) {
      error = String(e)
    }
  }
</script>

<Modal title="{repoLabel({ project, repo })} está en los dos lados" onclose={close}>
  <p>Conservar la copia local: trabajás en este equipo. Al devolver el repo, se copian las diferencias al pendrive.</p>
  <p>Conservar la copia del pendrive: la carpeta local va a la Papelera y el repo sigue en el pendrive.</p>
  {#if error}<p class="err">{error}</p>{/if}
  {#snippet footer()}
    <button onclick={close}>Cancelar</button>
    <button onclick={() => pick(false)}>Conservar la del pendrive (la local va a la Papelera)</button>
    <button class="primary" onclick={() => pick(true)}>Conservar la copia local</button>
  {/snippet}
</Modal>
