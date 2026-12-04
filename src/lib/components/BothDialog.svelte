<script lang="ts">
  import { ask } from '@tauri-apps/plugin-dialog'
  import { resolveBoth } from '../api'
  import { refresh, repoLabel, store } from '../store.svelte'
  import Modal from './Modal.svelte'

  let { project, repo }: { project: string; repo: string } = $props()
  const close = () => (store.dialog = null)
  let error = $state('')

  async function pick(keepMac: boolean) {
    if (!keepMac && !(await ask('La copia de la Mac va a la Papelera.', { kind: 'warning' }))) return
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
  <p>Quedarme con la de la Mac: el repo pasa a estar en la Mac. Al devolverlo, el pendrive queda igual que la Mac y solo se copian las diferencias.</p>
  <p>Quedarme con la del pendrive: la carpeta de la Mac va a la Papelera y el repo sigue en el pendrive.</p>
  {#if error}<p class="err">{error}</p>{/if}
  {#snippet footer()}
    <button onclick={close}>Cancelar</button>
    <button onclick={() => pick(false)}>Quedarme con la del pendrive (la de la Mac va a la Papelera)</button>
    <button class="primary" onclick={() => pick(true)}>Quedarme con la de la Mac</button>
  {/snippet}
</Modal>
