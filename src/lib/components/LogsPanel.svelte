<script lang="ts">
  import { tick } from 'svelte'
  import * as api from '../api'
  import { keyOf, store } from '../store.svelte'

  const repos = $derived.by(() => {
    const m = new Map<string, string>()
    for (const p of store.view?.projects ?? [])
      for (const r of p.repos)
        if (r.location === 'mac' || r.location === 'both' || store.setupLines[`${p.id}/${r.path}`])
          m.set(`${p.id}/${r.path}`, `${p.name}/${r.name ?? r.path}`)
    for (const k of Object.keys(store.setupLines)) if (!m.has(k)) m.set(k, k)
    return [...m]
  })
  let full = $state<string | null>(null)
  let repoSelect: HTMLSelectElement | undefined = $state()
  let area: HTMLElement | undefined = $state()
  let pinned = true

  // Un log completo pertenece a un repo: al cambiar de repo se vuelve al vivo.
  $effect(() => {
    store.logs.key
    full = null
  })

  // Desde "falló — ver log" (Task 15): abrir el panel en ese repo.
  $effect(() => {
    const d = store.dialog
    if (d?.kind === 'log') {
      store.logs.key = keyOf({ project: d.project, repo: d.repo })
      repoSelect?.focus()
      store.logs.open = true
      store.dialog = null
    }
  })

  $effect(() => { repoSelect?.focus() })

  const text = $derived(full ?? (store.logs.key ? (store.setupLines[store.logs.key] ?? []).join('\n') : ''))

  $effect(() => {
    text
    if (pinned) tick().then(() => area && (area.scrollTop = area.scrollHeight))
  })

  function onscroll() {
    if (area) pinned = area.scrollHeight - area.scrollTop - area.clientHeight < 8
  }

  async function loadFull() {
    const k = store.logs.key
    if (!k) return
    const i = k.indexOf('/')
    try {
      full = (await api.readLog(k.slice(0, i), k.slice(i + 1))) || '(log vacío)'
    } catch (e) {
      store.notices.push(String(e))
    }
  }
</script>

{#if store.logs.open}
  <section class="panel" id="panel-logs" aria-label="Logs de preparación">
    <div class="row">
      <select aria-label="Repo del log" bind:this={repoSelect} bind:value={store.logs.key}>
        <option value={null}>Elegí un repo…</option>
        {#each repos as [k, label] (k)}<option value={k}>{label}</option>{/each}
      </select>
      <button onclick={loadFull} disabled={!store.logs.key}>Ver log completo</button>
      {#if full !== null}<button class="link" onclick={() => (full = null)}>Ver en vivo</button>{/if}
    </div>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (el log se desplaza con el teclado) -->
    <pre tabindex="0" role="region" aria-label="Contenido del log" bind:this={area} {onscroll}>{text || (store.logs.key ? 'Sin líneas todavía.' : '')}</pre>
  </section>
{/if}

<style>
  .panel { border-top: 1px solid var(--border); background: var(--surface); padding: 8px 16px; display: flex; flex-direction: column; gap: 8px; }
  .row { display: flex; align-items: center; gap: 8px; }
  select { font: inherit; color: var(--text); background: var(--bg); border: 1px solid var(--border); border-radius: 6px; padding: 3px 8px; }
  pre { margin: 0; height: 180px; overflow: auto; background: var(--bg); border: 1px solid var(--border); border-radius: 6px; padding: 8px; font: 12px/1.4 ui-monospace, Menlo, monospace; user-select: text; white-space: pre-wrap; }
</style>
