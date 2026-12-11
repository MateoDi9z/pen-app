<script lang="ts">
  import { ask, open } from '@tauri-apps/plugin-dialog'
  import { getVersion } from '@tauri-apps/api/app'
  import { checkUpdate, getView, installCli, migrateDrive, saveSettings, setTheme, type Theme } from '../api'
  import { installUpdate, refresh, store } from '../store.svelte'
  import Modal from './Modal.svelte'

  // Copia de `Excludes::default()` (src-tauri/src/engine/walk.rs): cualquier otro nombre se confirma.
  const DEFAULT_DIRS = [
    'node_modules', 'target', '.venv', 'venv', '__pycache__', '.pytest_cache',
    '.mypy_cache', '.next', '.nuxt', '.svelte-kit', '.turbo', '.parcel-cache', '.vite',
  ]
  const DEFAULT_FILES = ['.DS_Store']

  const v = store.view!
  const welcome = store.dialog?.kind === 'settings' && !!store.dialog.welcome
  let macRoot = $state(v.mac_root)
  let driveName = $state(v.drive.name)
  let driveRoot = $state(v.drive.root)
  let dirs = $state(v.excludes.dirs.join('\n'))
  let files = $state(v.excludes.files.join('\n'))
  let error = $state('')
  let migrating = $state(false)
  // solo si la carpeta vieja (la guardada, no la que se está editando) existe en el pendrive
  let oldLayout = $state(v.drive.status === 'connected' && !/[\\/]penapp[\\/]workdir[\\/]?$/.test(v.drive.root))
  let theme = $state(v.theme)

  // se aplica al toque, sin esperar a Guardar (que se bloquea con repos en la Mac)
  async function changeTheme(t: Theme) {
    try {
      await setTheme(t)
      if (store.view) store.view.theme = t
    } catch (e) {
      error = String(e)
    }
  }
  let version = $state('')
  getVersion().then((v) => (version = v))
  let checking = $state(false)
  let cliMsg = $state('')
  const installPen = () => installCli().then((m) => (cliMsg = m)).catch((e) => (cliMsg = String(e)))
  let upMsg = $state('')

  async function check() {
    checking = true
    try {
      store.update = await checkUpdate()
      upMsg = store.update ? '' : 'Ya tenés la última versión.'
    } catch (e) {
      upMsg = String(e)
    } finally {
      checking = false
    }
  }
  // la bienvenida no se cierra sin guardar: sin carpetas la app no sirve
  const close = () => { if (!welcome) store.dialog = null }
  const lines = (s: string) => s.split('\n').map((l) => l.trim()).filter(Boolean)

  async function pick(cur: string) {
    const p = await open({ directory: true, defaultPath: cur })
    return typeof p === 'string' ? p : null
  }

  /** Pide confirmación si hay nombres fuera de la lista de fábrica: se borran del pendrive o se pierden. */
  async function confirmExcludes(ex: { dirs: string[]; files: string[] }) {
    const newDirs = ex.dirs.filter((d) => !DEFAULT_DIRS.includes(d))
    const newFiles = ex.files.filter((f) => !DEFAULT_FILES.includes(f))
    if (!newDirs.length && !newFiles.length) return true
    const parts = []
    if (newDirs.length)
      parts.push(`Carpetas: ${newDirs.join(', ')}. No viajan al equipo y al traer se borran del pendrive con todo su contenido (salvo que git versione algo adentro).`)
    if (newFiles.length)
      parts.push(`Archivos: ${newFiles.join(', ')}. No viajan: lo que cambies en el equipo se pierde al devolver.`)
    return ask(parts.join('\n\n'), { title: 'Exclusiones fuera de las de fábrica', kind: 'warning', okLabel: 'Guardar igual', cancelLabel: 'Revisar' })
  }

  /** Al elegir la carpeta del disco, el nombre sale del volumen (`/Volumes/<nombre>/…`). */
  async function pickDrive() {
    const p = await pick(driveRoot)
    if (!p) return
    driveRoot = p
    const vol = p.match(/^\/Volumes\/([^/]+)/)?.[1]
    if (vol) driveName = vol
  }

  async function save() {
    try {
      const ex = { dirs: lines(dirs), files: lines(files) }
      if (!(await confirmExcludes(ex))) return
      await saveSettings(macRoot.trim(), driveName.trim(), driveRoot.trim(), ex)
      store.dialog = null
      refresh()
    } catch (e) {
      error = String(e)
    }
  }

  async function migrate() {
    if (!(await ask('Se moverá toda la carpeta actual al nuevo formato penapp/workdir del mismo pendrive. Cerrá los procesos que usen estos archivos y devolvé todos los repos antes de continuar.', { title: 'Migrar biblioteca', kind: 'warning', okLabel: 'Migrar', cancelLabel: 'Cancelar' }))) return
    migrating = true
    error = ''
    try {
      await migrateDrive()
      driveRoot = (await getView()).drive.root
      oldLayout = false
      await refresh()
    } catch (e) {
      error = String(e)
    } finally {
      migrating = false
    }
  }
</script>

<Modal title={welcome ? '¡Bienvenido a PENAPP!' : 'Ajustes'} onclose={close}>
  {#if welcome}
    <p class="muted">Elegí dónde trabajás en este equipo y dónde guardás los proyectos en tu disco externo. Después lo podés cambiar en ⚙.</p>
  {/if}
  <label>Carpeta de trabajo en el equipo
    <span class="field"><input type="text" bind:value={macRoot} /><button onclick={async () => (macRoot = (await pick(macRoot)) ?? macRoot)}>Elegir…</button></span>
  </label>
  <label>Nombre del pendrive
    <input type="text" bind:value={driveName} />
  </label>
  <label>Carpeta de proyectos en el pendrive
    <span class="field"><input type="text" bind:value={driveRoot} /><button onclick={pickDrive}>Elegir…</button></span>
  </label>
  {#if !welcome && oldLayout}
    <p class="muted">Tu biblioteca usa el formato anterior. Migrala al nuevo formato antes de usar Vault.</p>
    <button disabled={migrating} onclick={migrate}>{migrating ? 'Migrando…' : 'Migrar biblioteca…'}</button>
  {/if}
  <label>Carpetas regenerables (no viajan y al traer se borran del pendrive), una por línea
    <textarea rows="4" bind:value={dirs}></textarea>
  </label>
  <label>Archivos que nunca viajan (se pierden al devolver), uno por línea
    <textarea rows="3" bind:value={files}></textarea>
  </label>
  <label>Apariencia
    <select bind:value={theme} onchange={() => changeTheme(theme)}>
      <option value="auto">Automática (como el sistema)</option>
      <option value="light">Clara</option>
      <option value="dark">Oscura</option>
    </select>
  </label>
  {#if !welcome}
    <div class="field">
      <span class="muted grow">PENAPP v{version}{upMsg ? ` · ${upMsg}` : ''}</span>
      {#if store.update}
        <button class="primary" disabled={store.updating} onclick={installUpdate}>
          {store.updating ? 'Actualizando…' : `Actualizar a v${store.update}`}
        </button>
      {:else}
        <button disabled={checking} onclick={check}>{checking ? 'Buscando…' : 'Buscar actualizaciones'}</button>
      {/if}
    </div>
  {/if}
  {#if !welcome}
    <div class="field">
      <span class="muted grow">{cliMsg || 'Comando pen para la terminal y los agentes.'}</span>
      <button onclick={installPen}>Instalar comando pen</button>
    </div>
  {/if}
  {#if error}<p class="err">{error}</p>{/if}
  {#snippet footer()}
    {#if !welcome}<button onclick={close}>Cancelar</button>{/if}
    <button class="primary" disabled={migrating} onclick={save}>Guardar</button>
  {/snippet}
</Modal>

<style>
  label { display: flex; flex-direction: column; gap: 4px; }
  .field { display: flex; gap: 8px; }
  .field { align-items: center; }
  .field input { flex: 1; }
  .grow { flex: 1; }
  .muted { color: var(--muted); margin: 0; }
</style>
