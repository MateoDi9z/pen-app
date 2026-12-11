<script lang="ts">
  import { ask, open } from '@tauri-apps/plugin-dialog'
  import { archiveProject, cloneRepo, removeProject, saveProject, scanProject, setRepos, suggestSteps, type Step } from '../api'
  import { refresh, store } from '../store.svelte'
  import Modal from './Modal.svelte'
  import StepsEditor from './StepsEditor.svelte'

  type Item = { path: string; name: string; where: string; checked: boolean; steps: Step[]; wt: boolean }

  const view = store.view!
  const d = store.dialog
  const existing = d?.kind === 'project' && d.id ? view.projects.find((p) => p.id === d.id) : undefined
  const disk = existing ? view.drives.find(d => d.id === existing.drive_id) : view.drive
  let id = $state<string | null>(existing?.id ?? null)
  let name = $state(existing?.name ?? '')
  let dir = $state(existing?.dir ?? '')
  let logo = $state<string | null>(null) // solo si se eligió una nueva
  let items = $state<Item[]>(
    (existing?.repos ?? []).map((r) => ({
      path: r.path,
      name: r.name ?? '',
      where: r.location === 'mac' ? 'Mac' : r.location === 'drive' ? 'pendrive' : r.location === 'both' ? 'los dos' : 'no lo encuentro ahora',
      checked: true,
      steps: r.steps.map((s) => ({ ...s })),
      wt: r.steps_in_worktrees,
    })),
  )
  let createdHere = false
  /** nombre y carpeta tal como están guardados */
  let saved = { name: existing?.name ?? '', dir: existing?.dir ?? '' }
  let error = $state('')
  let busy = $state(false)
  let url = $state('')
  let cloneMac = $state(disk?.status !== 'connected')
  let cloning = $state(false)

  const rel = (p: string, root: string) => {
    const r = root.replace(/\/+$/, '')
    return p.startsWith(r + '/') ? p.slice(r.length + 1).replace(/\/+$/, '') : null
  }

  async function pickDir() {
    const p = await open({ directory: true, defaultPath: disk?.root ?? view.mac_root })
    if (typeof p !== 'string') return
    const r = (disk && rel(p, disk.root)) ?? rel(p, view.mac_root)
    if (r) {
      dir = r
      error = ''
    } else error = `Elegiste ${p}: tiene que ser una subcarpeta de ${disk ? `${disk.root} o de ` : ''}${view.mac_root}, no la raíz misma.`
  }

  async function pickLogo() {
    const p = await open({ filters: [{ name: 'Imagen', extensions: ['png', 'jpg', 'jpeg', 'svg'] }] })
    if (typeof p === 'string') logo = p
  }

  // se busca (o clona) en la carpeta escrita, no en la guardada: primero se guarda si cambió
  async function ensureSaved(): Promise<string> {
    const want = { name: name.trim(), dir: dir.trim() }
    if (!id) {
      id = await saveProject(null, want.name, want.dir, logo)
      createdHere = true
      saved = want
    } else if (want.name !== saved.name || want.dir !== saved.dir) {
      await saveProject(id, want.name, want.dir, null)
      saved = want
    }
    return id
  }

  async function clone() {
    busy = cloning = true
    try {
      await cloneRepo(await ensureSaved(), url.trim(), cloneMac)
      url = ''
    } catch (e) {
      error = String(e)
      return
    } finally {
      busy = cloning = false
    }
    await scan()
  }

  async function scan() {
    busy = true
    try {
      const found = await scanProject(await ensureSaved())
      const next: Item[] = items.map((i) => ({ ...i, where: 'no lo encuentro ahora' }))
      for (const f of found) {
        const where = f.on_mac && f.on_drive ? 'los dos' : f.on_mac ? 'Mac' : 'pendrive'
        const cur = next.find((i) => i.path === f.path)
        if (cur) cur.where = where
        else next.push({ path: f.path, name: '', where, checked: true, steps: f.steps, wt: true })
      }
      items = next
      error = ''
    } catch (e) {
      error = String(e)
    } finally {
      busy = false
    }
  }

  async function save() {
    busy = true
    try {
      const pid = await saveProject(id, name.trim(), dir.trim(), logo)
      id = pid
      createdHere = false
      saved = { name: name.trim(), dir: dir.trim() }
      const repos = items.filter((i) => i.checked).map((i) => ({
        path: i.path,
        name: i.name.trim() || null,
        steps: i.steps.filter((s) => s.cmd.trim()).map((s) => ({ dir: s.dir.trim() || '.', cmd: s.cmd.trim() })),
        steps_in_worktrees: i.wt,
      }))
      await setRepos(pid, repos)
      store.dialog = null
      refresh()
    } catch (e) {
      error = String(e)
    } finally {
      busy = false
    }
  }

  async function cancel() {
    if (busy) return
    // el proyecto creado solo para escanear no tiene repos: se puede quitar sin riesgo
    if (createdHere && id) await removeProject(id).catch(() => {})
    store.dialog = null
    refresh()
  }

  async function archive() {
    const msg = 'El proyecto completo del pendrive pasa a un ZIP en Vault (sin las carpetas de dependencias que se regeneran). Cerrá lo que lo esté usando. Se puede restaurar desde Vault.'
    if (!id || !(await ask(msg, { kind: 'warning' }))) return
    busy = true
    try {
      await archiveProject(id)
      store.dialog = null
    } catch (e) {
      error = String(e)
    } finally {
      busy = false
      refresh()
    }
  }

  async function remove() {
    if (!id || !(await ask('Se quita de PENAPP. No se borra ningún archivo.', { kind: 'warning' }))) return
    try {
      await removeProject(id)
      store.dialog = null
      refresh()
    } catch (e) {
      error = String(e)
    }
  }
</script>

<Modal title={existing ? 'Editar proyecto' : 'Nuevo proyecto'} onclose={cancel}>
  <label>Nombre <input type="text" bind:value={name} /></label>
  <label>Carpeta (dentro del pendrive o de la Mac)
    <span class="field"><input type="text" bind:value={dir} /><button onclick={pickDir}>Elegir…</button></span>
  </label>
  <div class="field">
    <span class="muted grow">Logo: {logo ?? (existing?.logo ? 'el actual' : 'ninguno')}</span>
    <button onclick={pickLogo}>Elegir logo…</button>
  </div>
  <div class="field">
    <strong class="grow">Repos</strong>
    <button disabled={busy || !name.trim() || !dir.trim()} onclick={scan}>Buscar repos</button>
  </div>
  <div class="field">
    <input type="text" placeholder="URL de git para clonar" aria-label="URL de git para clonar" bind:value={url} />
    <select aria-label="Dónde clonar" bind:value={cloneMac}>
      <option value={false} disabled={disk?.status !== 'connected'}>en {disk?.name ?? 'el pendrive'}</option>
      <option value={true}>en la Mac</option>
    </select>
    <button disabled={busy || !name.trim() || !dir.trim() || !url.trim()} onclick={clone}>{cloning ? 'Clonando…' : 'Clonar'}</button>
  </div>
  {#each items as it (it.path)}
    <div class="repo">
      <label class="field">
        <input type="checkbox" bind:checked={it.checked} />
        <span class="grow">{it.path}</span>
        <span class="muted">{it.where}</span>
      </label>
      {#if it.checked}
        <input type="text" placeholder="Nombre (opcional, si no se muestra {it.path})" aria-label="Nombre de {it.path}" bind:value={it.name} />
      {/if}
      {#if it.checked && id}
        <StepsEditor bind:steps={it.steps} bind:wt={it.wt} suggest={() => suggestSteps(id!, it.path)} />
      {/if}
    </div>
  {:else}
    <p class="muted">Todavía no hay repos. Tocá "Buscar repos".</p>
  {/each}
  {#if error}<p class="err">{error}</p>{/if}
  {#snippet footer()}
    {#if existing}<button class="danger" onclick={remove}>Quitar proyecto</button>{#if disk?.id === view.drive.id}<button disabled={busy || disk?.status !== 'connected'} title="Mover el proyecto del pendrive a un ZIP en Vault" onclick={archive}>Archivar en Vault</button>{/if}<span class="grow"></span>{/if}
    <button disabled={busy} onclick={cancel}>Cancelar</button>
    <button class="primary" disabled={busy || !name.trim() || !dir.trim()} onclick={save}>Guardar</button>
  {/snippet}
</Modal>

<style>
  label { display: flex; flex-direction: column; gap: 4px; }
  .field { display: flex; gap: 8px; align-items: center; flex-direction: row; }
  .field input[type='text'] { flex: 1; }
  .grow { flex: 1; }
  .repo { display: flex; flex-direction: column; gap: 8px; }
</style>
