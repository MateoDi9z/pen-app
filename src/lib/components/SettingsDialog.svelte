<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog'
  import { saveSettings } from '../api'
  import { refresh, store } from '../store.svelte'
  import Modal from './Modal.svelte'

  const v = store.view!
  let macRoot = $state(v.mac_root)
  let driveName = $state(v.drive.name)
  let driveRoot = $state(v.drive.root)
  let dirs = $state(v.excludes.dirs.join('\n'))
  let files = $state(v.excludes.files.join('\n'))
  let error = $state('')
  const close = () => (store.dialog = null)
  const lines = (s: string) => s.split('\n').map((l) => l.trim()).filter(Boolean)

  async function pick(cur: string) {
    const p = await open({ directory: true, defaultPath: cur })
    return typeof p === 'string' ? p : null
  }

  async function save() {
    try {
      await saveSettings(macRoot.trim(), driveName.trim(), driveRoot.trim(), { dirs: lines(dirs), files: lines(files) })
      close()
      refresh()
    } catch (e) {
      error = String(e)
    }
  }
</script>

<Modal title="Ajustes" onclose={close}>
  <label>Carpeta de trabajo en la Mac
    <span class="field"><input type="text" bind:value={macRoot} /><button onclick={async () => (macRoot = (await pick(macRoot)) ?? macRoot)}>Elegir…</button></span>
  </label>
  <label>Nombre del pendrive
    <input type="text" bind:value={driveName} />
  </label>
  <label>Carpeta de proyectos en el pendrive
    <span class="field"><input type="text" bind:value={driveRoot} /><button onclick={async () => (driveRoot = (await pick(driveRoot)) ?? driveRoot)}>Elegir…</button></span>
  </label>
  <label>No copiar estas carpetas (una por línea)
    <textarea rows="4" bind:value={dirs}></textarea>
  </label>
  <label>No copiar estos archivos (una por línea)
    <textarea rows="3" bind:value={files}></textarea>
  </label>
  {#if error}<p class="err">{error}</p>{/if}
  {#snippet footer()}
    <button onclick={close}>Cancelar</button>
    <button class="primary" onclick={save}>Guardar</button>
  {/snippet}
</Modal>

<style>
  label { display: flex; flex-direction: column; gap: 4px; }
  .field { display: flex; gap: 8px; }
  .field input { flex: 1; }
</style>
