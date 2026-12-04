<script lang="ts">
  import { convertFileSrc } from '@tauri-apps/api/core'
  import { ask } from '@tauri-apps/plugin-dialog'
  import { untrack } from 'svelte'
  import { cancelSetup, enqueue, openIn, reposSize, retrySetup, type ProjectView, type RepoView } from '../api'
  import { humanBytes } from '../format'
  import { keyOf, refresh, store } from '../store.svelte'

  let { project, side, repos, disabled }: {
    project: ProjectView
    side: 'mac' | 'drive'
    repos: RepoView[]
    disabled: boolean
  } = $props()

  const skey = $derived(`${side}:${project.id}`)
  const fits = (r: RepoView) => r.location === (side === 'mac' ? 'mac' : 'drive')
  const label = (r: RepoView) => r.name ?? r.path
  const eligible = $derived(repos.filter(fits).map((r) => r.path))
  const marked = $derived(store.selection[skey] ?? [])
  const allMarked = $derived(eligible.length > 0 && eligible.every((p) => marked.includes(p)))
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

  async function move() {
    const picked = eligible.filter((p) => marked.includes(p))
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

  type Act = { text: string; action: () => void }
  const fail = (e: unknown) => store.notices.push(String(e))

  function status(r: RepoView): { text: string; title?: string; action?: () => void; extra?: Act } {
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
      return { text: 'terminando…' }
    }
    if (store.queue.some((j) => j.kind !== 'clean' && keyOf(j.repo) === key)) return { text: 'en cola' }
    if (r.location === 'both')
      return { text: 'en los dos lados — elegir', action: () => (store.dialog = { kind: 'both', project: project.id, repo: r.path }) }
    if (r.location === 'missing') return { text: 'no encontrado' }
    const last = store.lastResult[key]
    if (last?.type === 'conflicts')
      return { text: 'conflictos — resolver', action: () => (store.dialog = { kind: 'conflicts', project: project.id, repo: r.path }) }
    if (last?.type === 'error') return { text: `falló: ${last.message}`, title: last.message }
    if (side === 'mac') {
      const s = r.setup
      const cancel = { text: 'cancelar', action: () => cancelSetup(project.id, r.path).catch(fail) }
      if (s.type === 'running') return { text: `preparando ${s.step}/${s.total} · ${s.cmd}`, extra: cancel }
      if (s.type === 'queued') return { text: 'preparación en cola', extra: cancel }
      if (s.type === 'failed')
        return {
          text: 'falló — ver log',
          title: s.message,
          action: () => (store.dialog = { kind: 'log', project: project.id, repo: r.path }),
          extra: { text: 'reintentar', action: () => retrySetup(project.id, r.path).catch(fail) },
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
    <span class="muted">{repos.length} {repos.length === 1 ? 'repo' : 'repos'}</span>
    {#if !(side === 'drive' && disabled)}
      <button class="pill" title="Lo que ocupa {side === 'mac' ? 'en la Mac' : 'en el pendrive'}, con dependencias y todo. Tocá para recalcular." onclick={measure}>
        {size == null ? '…' : humanBytes(size)}
      </button>
    {/if}
  </div>
  {#each repos as r (r.path)}
    {@const st = status(r)}
    <div class="row">
      <label>
        <input type="checkbox" disabled={!fits(r)} checked={marked.includes(r.path)} onchange={() => toggle(r.path)} />
        <span title={r.name ? r.path : undefined}>{label(r)}</span>
      </label>
      <span class="acts">
        {#if fits(r) || r.location === 'both'}
          <button
            class="link term"
            title="Abrir en Finder"
            aria-label="Abrir {label(r)} en Finder"
            onclick={() => openIn(project.id, r.path, side === 'mac', true).catch(fail)}
          >
            <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
              <path d="M1.5 3.5h4l1.5 1.5h7.5v8h-13z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" />
            </svg>
          </button>
          <button
            class="link term"
            title="Abrir en Warp"
            aria-label="Abrir {label(r)} en Warp"
            onclick={() => openIn(project.id, r.path, side === 'mac', false).catch(fail)}>&gt;_</button>
        {/if}
        {#if st.action}
          <button class="link" title={st.title} onclick={st.action}>{st.text}</button>
        {:else}
          <span class="muted status" title={st.title}>{st.text}</span>
        {/if}
        {#if st.extra}
          <button class="link extra" onclick={st.extra.action}>{st.extra.text}</button>
        {/if}
      </span>
    </div>
  {/each}
  <div class="foot">
    <label>
      <input type="checkbox" disabled={!eligible.length} checked={allMarked} onchange={toggleAll} />
      <span>Todos</span>
    </label>
    <button
      class="primary"
      disabled={disabled || !eligible.length}
      title={disabled ? 'El pendrive no está conectado.' : !eligible.length ? 'No hay repos para mover.' : ''}
      onclick={move}
    >
      {side === 'mac' ? 'Devolver →' : '← Traer'}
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
  .pill { flex: none; padding: 0 8px; border-radius: 999px; font-size: 11px; color: var(--muted); font-variant-numeric: tabular-nums; }
  img, .logo { width: 24px; height: 24px; border-radius: 6px; flex: none; object-fit: cover; }
  .logo { display: grid; place-items: center; color: #fff; font-size: 11px; font-weight: 600; }
</style>
