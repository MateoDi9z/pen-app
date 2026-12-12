<script lang="ts">
  import { convertFileSrc } from '@tauri-apps/api/core'
  import { ask } from '@tauri-apps/plugin-dialog'
  import { untrack } from 'svelte'
  import { archiveProject, cancelSetup, enqueue, openIn, reposSize, retrySetup, type DriveView, type ProjectView, type RepoView } from '../api'
  import { humanBytes } from '../format'
  import { keyOf, refresh, store } from '../store.svelte'

  let { project, side, repos, disk }: {
    project: ProjectView
    side: 'mac' | 'drive'
    repos: RepoView[]
    disk: DriveView | undefined
  } = $props()

  const disabled = $derived(disk?.status !== 'connected')
  const diskName = $derived(disk?.name ?? project.drive_id)
  const unavailable = $derived(disk?.status === 'folder_missing' ? `Falta la carpeta de ${diskName}` : `Conectá ${diskName}`)
  const skey = $derived(`${side}:${project.id}`)
  const fits = (r: RepoView) => r.location === (side === 'mac' ? 'mac' : 'drive')
  const label = (r: RepoView) => r.name ?? r.path
  const eligible = $derived(repos.filter(fits).map((r) => r.path))
  const marked = $derived(store.selection[skey] ?? [])
  const picked = $derived(eligible.filter((p) => marked.includes(p)))
  const allMarked = $derived(eligible.length > 0 && picked.length === eligible.length)
  const moveCount = $derived(picked.length || eligible.length)
  const initials = $derived(project.name.trim().slice(0, 2).toUpperCase())
  const hue = $derived([...project.name].reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 360, 0))

  // Peso de la carpeta con todo: se recalcula cuando un repo se mueve, se prepara o se limpia, o al tocarlo.
  let size = $state<number | null>(null)
  let seq = 0
  function measure() {
    const n = ++seq
    reposSize(project.id, repos.map((r) => r.path), side === 'mac')
      .then((b) => n === seq && (size = b))
      .catch(() => n === seq && (size = null))
  }
  const sizeKey = $derived(`${disabled}|${repos.map((r) => `${r.path}:${r.location}:${r.setup.type}:${r.pending_clean}`).join('|')}`)
  $effect(() => {
    void sizeKey
    untrack(measure)
  })

  function toggle(path: string) {
    store.selection[skey] = marked.includes(path) ? marked.filter((p) => p !== path) : [...marked, path]
  }
  const toggleAll = () => (store.selection[skey] = allMarked ? [] : [...eligible])
  let allBox: HTMLInputElement | undefined
  $effect(() => {
    if (allBox) allBox.indeterminate = picked.length > 0 && !allMarked
  })

  async function move() {
    const paths = picked.length ? picked : eligible
    if (side === 'mac') {
      for (const r of repos.filter((r) => paths.includes(r.path))) {
        const s = r.setup
        const msg = s.type === 'running' ? `Se va a cortar ${s.cmd}` : s.type === 'queued' ? 'Se va a cancelar la preparación' : ''
        if (msg && !(await ask(`${label(r)}: ${msg}`, { kind: 'warning' }))) return
      }
    }
    try {
      await enqueue(side === 'mac' ? { return: { use_mac: false } } : 'bring', project.id, paths)
      store.selection[skey] = []
    } catch (e) {
      store.notices.push(String(e))
    }
    refresh()
  }

  async function archiveRepo(r: RepoView) {
    const msg = `${label(r)} pasa del pendrive a un ZIP en Vault (sin las carpetas de dependencias que se regeneran). Cerrá lo que lo esté usando. Se puede restaurar desde Vault.`
    if (!(await ask(msg, { title: 'Archivar repo en Vault', kind: 'warning', okLabel: 'Archivar', cancelLabel: 'Cancelar' }))) return
    try {
      await archiveProject(`${project.id}/${r.path}`)
    } catch (e) {
      fail(e)
    }
    refresh()
  }

  type Act = { text: string; action: () => void }
  /** Pasos de preparación: `step` es el que corre (o el que falló), desde 1. */
  type Prep = { step: number; total: number; failed: boolean; label: string }
  const fail = (e: unknown) => store.notices.push(String(e))

  function status(r: RepoView): { text: string; title?: string; action?: () => void; extra?: Act; prep?: Prep } {
    const key = keyOf({ project: project.id, repo: r.path })
    const cur = store.current
    if (cur && keyOf(cur.repo) === key) {
      if (cur.kind === 'clean') return { text: 'limpiando pendrive' }
      const p = store.progress[cur.id]
      if (!p || p.phase === 'scanning') return { text: 'revisando…' }
      if (p.phase === 'copying')
        return { text: `copiando ${p.bytes_total ? Math.floor((p.bytes_done / p.bytes_total) * 100) : 0} %` }
      if (p.phase === 'verifying') return { text: 'verificando…' }
      if (p.phase === 'cleaning') return { text: 'limpiando pendrive' }
      if (p.phase === 'deleting') return { text: 'borrando del equipo…' }
      return { text: 'terminando…' }
    }
    if (store.queue.some((j) => j.kind !== 'clean' && keyOf(j.repo) === key)) return { text: 'en cola' }
    if (r.location === 'both' && disabled) return { text: 'en los dos lados' }
    if (r.location === 'both')
      return { text: 'en los dos lados — elegir', action: () => (store.dialog = { kind: 'both', project: project.id, repo: r.path }) }
    if (r.location === 'missing') return { text: 'no encontrado' }
    const last = store.lastResult[key]
    if (last?.type === 'conflicts' && disabled) return { text: 'conflictos pendientes' }
    if (last?.type === 'conflicts')
      return { text: 'conflictos — resolver', action: () => (store.dialog = { kind: 'conflicts', project: project.id, repo: r.path }) }
    if (last?.type === 'error') return { text: `falló: ${last.message}`, title: last.message }
    if (side === 'mac') {
      const s = r.setup
      const cancel = { text: 'cancelar', action: () => cancelSetup(project.id, r.path).catch(fail) }
      if (s.type === 'running') {
        const label = `Preparando, paso ${s.step} de ${s.total}: ${s.cmd}`
        return { text: '', extra: cancel, prep: { step: s.step, total: s.total, failed: false, label } }
      }
      if (s.type === 'queued') return { text: 'preparación en cola', extra: cancel }
      if (s.type === 'failed')
        return {
          text: 'falló — ver log',
          title: s.message,
          action: () => (store.dialog = { kind: 'log', project: project.id, repo: r.path }),
          extra: { text: 'reintentar', action: () => retrySetup(project.id, r.path).catch(fail) },
          prep: { step: s.step, total: s.total, failed: true, label: s.step ? `Falló el paso ${s.step} de ${s.total}` : 'Falló antes de empezar' },
        }
      return { text: 'listo' }
    }
    return { text: '' }
  }
</script>

<article>
  <div class="head">
    {#if project.logo}
      <img src={convertFileSrc(project.logo)} alt="" />
    {:else}
      <span class="logo" style:background="hsl({hue} 45% 45%)">{initials}</span>
    {/if}
    <button class="link name" onclick={() => (store.dialog = { kind: 'project', id: project.id })}>{project.name}</button>
    {#if side === 'mac' && (store.view?.drives.length ?? 0) > 1}<span class="muted">{diskName}</span>{/if}
    <span class="muted">{repos.length} {repos.length === 1 ? 'repo' : 'repos'}</span>
    {#if !(side === 'drive' && disabled)}
      <button class="pill" title="Lo que ocupa {side === 'mac' ? 'en el equipo' : 'en el pendrive'}, con dependencias y todo. Tocá para recalcular." onclick={measure}>
        {size == null ? '…' : humanBytes(size)}
      </button>
    {/if}
  </div>
  {#each repos as r (r.path)}
    {@const st = status(r)}
    {@const branch = side === 'mac' ? r.branch_mac : r.branch_drive}
    <div class="row">
      <label>
        <input type="checkbox" disabled={!fits(r)} checked={marked.includes(r.path)} onchange={() => toggle(r.path)} />
        <span title={r.name ? r.path : undefined}>{label(r)}</span>
      </label>
      <span class="acts">
        {#if branch}
          <span class="pill branch" title="{branch.last_known ? 'Última rama conocida' : 'Rama'}: {branch.name}" aria-label="{branch.last_known ? 'Última rama conocida' : 'Rama'}: {branch.name}">{branch.last_known ? 'últ. ' : ''}{branch.name}</span>
        {/if}
        {#if fits(r) && r.worktrees && (side === 'mac' || !disabled)}
          <button class="pill wts" title="Ver y borrar los worktrees" aria-label="Ver y borrar los worktrees de {label(r)}" onclick={() => (store.dialog = { kind: 'worktrees', project: project.id, repo: r.path, mac: side === 'mac' })}>
            {r.worktrees} {r.worktrees === 1 ? 'worktree' : 'worktrees'}
          </button>
        {/if}
        {#if side === 'drive' && fits(r) && r.path !== '.' && !disabled && disk?.id === store.view?.drive.id}
          <button class="link term" title="Archivar en Vault" aria-label="Archivar {label(r)} en Vault" onclick={() => archiveRepo(r)}>
            <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
              <path d="M1.5 2.5h13v3h-13zM2.5 5.5v8h11v-8M6 8.5h4" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" />
            </svg>
          </button>
        {/if}
        {#if (fits(r) || r.location === 'both') && (side === 'mac' || !disabled)}
          <button
            class="link term"
            title="Abrir carpeta"
            aria-label="Abrir la carpeta de {label(r)}"
            onclick={() => openIn(project.id, r.path, side === 'mac', true).catch(fail)}
          >
            <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
              <path d="M1.5 3.5h4l1.5 1.5h7.5v8h-13z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" />
            </svg>
          </button>
          <button
            class="link term"
            title="Abrir terminal"
            aria-label="Abrir una terminal en {label(r)}"
            onclick={() => openIn(project.id, r.path, side === 'mac', false).catch(fail)}>&gt;_</button>
        {/if}
        {#if st.prep}
          <span class="prep" class:bad={st.prep.failed} role="img" aria-label={st.prep.label} title={st.prep.label}>
            {#if !st.prep.failed}<span class="spin"></span>{/if}
            {#each Array(st.prep.total).fill(0) as _, i (i)}
              <span class="dot" class:done={i < st.prep.step - 1} class:cur={i === st.prep.step - 1}></span>
            {/each}
          </span>
        {/if}
        {#if st.action}
          <button class="link" class:bad={st.prep?.failed} title={st.title} aria-label="{st.text} {label(r)}" onclick={st.action}>{st.text}</button>
        {:else}
          <span class="muted status" title={st.title}>{st.text}</span>
        {/if}
        {#if st.extra}
          <button class="link extra" aria-label="{st.extra.text} {label(r)}" onclick={st.extra.action}>{st.extra.text}</button>
        {/if}
      </span>
    </div>
  {/each}
  <div class="foot">
    <label>
      <input bind:this={allBox} type="checkbox" disabled={!eligible.length} checked={allMarked} onchange={toggleAll} />
      <span>Todos</span>
    </label>
    <button
      class="primary"
      disabled={disabled || !eligible.length}
      title={disabled ? unavailable : !eligible.length ? 'No hay repos para mover.' : ''}
      onclick={move}
    >
      {side === 'mac' ? 'Devolver' : 'Traer'} {moveCount} {moveCount === 1 ? 'repo' : 'repos'}{disabled ? ` · ${unavailable}` : ''}
    </button>
  </div>
</article>

<style>
  article { background: var(--surface); border: 1px solid var(--border); border-radius: 8px; padding: 8px 16px; display: flex; flex-direction: column; gap: 8px; }
  .head, .row, .foot, label { display: flex; align-items: center; gap: 8px; }
  .name { flex: 1; text-align: left; color: var(--text); font-weight: 600; }
  .row, .foot { justify-content: space-between; }
  .row label { min-width: 0; }
  .row label span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .acts { display: flex; gap: 8px; min-width: 0; }
  .status { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .extra, .term { flex: none; }
  .term { font-family: ui-monospace, monospace; display: inline-flex; align-items: center; }
  .muted { color: var(--muted); }
  .prep { display: inline-flex; align-items: center; gap: 3px; flex: none; }
  .spin { width: 10px; height: 10px; margin-right: 3px; border-radius: 50%; border: 1.5px solid var(--border); border-top-color: var(--accent); animation: spin 0.8s linear infinite; }
  .dot { width: 6px; height: 6px; border-radius: 50%; border: 1px solid var(--muted); }
  .dot.done { background: var(--ok); border-color: var(--ok); }
  .dot.cur { background: var(--accent); border-color: var(--accent); }
  .bad .dot.cur { background: var(--danger); border-color: var(--danger); }
  .link.bad { color: var(--danger); }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (prefers-reduced-motion: reduce) { .spin { animation: none; } }
  .pill { flex: none; padding: 0 8px; border-radius: 999px; font-size: 11px; color: var(--muted); font-variant-numeric: tabular-nums; }
  .wts { border: 1px solid var(--border); background: var(--surface); }
  .branch { flex: 0 1 auto; min-width: 0; max-width: 120px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; background: var(--surface); border: 1px solid var(--border); }
  img, .logo { width: 24px; height: 24px; border-radius: 6px; flex: none; object-fit: contain; }
  .logo { display: grid; place-items: center; color: #fff; font-size: 11px; font-weight: 600; }
</style>
