<script lang="ts">
  import { tick } from 'svelte'
  import { reorderProjects } from '../api'
  import { refresh, store } from '../store.svelte'
  import Modal from './Modal.svelte'

  let projects = $state((store.view?.projects ?? []).map(({ id, name }) => ({ id, name })))
  let active = $state(0)
  let list: HTMLDivElement
  let dragging = $state<number | null>(null)
  let saving = $state(false)
  let error = $state('')

  function move(to: number) {
    if (to < 0 || to >= projects.length || to === active) return
    const [project] = projects.splice(active, 1)
    projects.splice(to, 0, project)
    active = to
  }

  function navigate(e: KeyboardEvent) {
    if (saving || e.ctrlKey || e.metaKey || e.shiftKey) return
    if (e.key === 'Enter') {
      e.preventDefault()
      if (!e.repeat) void save()
      return
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
    e.preventDefault()
    const next = active + (e.key === 'ArrowDown' ? 1 : -1)
    if (next < 0 || next >= projects.length) return
    if (e.altKey) move(next)
    else active = next
    tick().then(() => list?.children[active]?.scrollIntoView({ block: 'nearest' }))
  }

  function rowAt(target: Element | null) {
    const row = target?.closest<HTMLElement>('[data-position]')
    return row && list.contains(row) ? Number(row.dataset.position) : -1
  }

  function startDrag(e: PointerEvent) {
    const index = rowAt(e.target instanceof Element ? e.target : null)
    if (saving || !e.isPrimary || e.button !== 0 || index < 0) return
    list.focus()
    active = index
    dragging = e.pointerId
  }

  function drag(e: PointerEvent) {
    if (e.pointerId !== dragging) return
    move(rowAt(document.elementFromPoint(e.clientX, e.clientY)))
  }

  function close() {
    if (!saving) store.dialog = null
  }

  async function save() {
    if (saving) return
    saving = true
    error = ''
    try {
      await reorderProjects(projects.map(p => p.id))
      await refresh()
      store.dialog = null
    } catch (e) {
      error = String(e)
    } finally {
      saving = false
    }
  }
</script>

<Modal title="Ordenar proyectos" onclose={close}>
  <p id="order-hint">Arrastrá un proyecto o elegilo con ↑ y ↓. Movelo con ⌥↑ y ⌥↓. Enter guarda; Esc cancela.</p>
  <div role="listbox" aria-label="Orden de los proyectos" aria-describedby="order-hint" tabindex="0"
    aria-activedescendant={projects.length ? `order-row-${active}` : undefined}
    bind:this={list} onkeydown={navigate} onpointerdown={startDrag}>
    {#each projects as p, i (p.id)}
      <div role="option" aria-selected={active === i} id={`order-row-${i}`} data-position={i}>
        <span aria-hidden="true" class="grip"></span>{p.name}
      </div>
    {/each}
  </div>
  {#if error}<p class="err" role="alert">{error}</p>{/if}
  {#snippet footer()}
    <button disabled={saving} onclick={close}>Cancelar</button>
    <button class="primary" disabled={saving} onclick={save}>{saving ? 'Guardando…' : 'Listo'}</button>
  {/snippet}
</Modal>

<svelte:window onpointermove={drag} onpointercancel={() => dragging = null} onpointerup={() => dragging = null} onblur={() => dragging = null} />

<style>
  p { margin: 0; color: var(--muted); }
  [role=listbox] { border: 1px solid var(--border); border-radius: 6px; }
  [role=option] { display: flex; align-items: center; gap: 10px; padding: 8px; cursor: grab; touch-action: none; overflow-wrap: anywhere; }
  [aria-selected=true] { background: var(--surface); box-shadow: inset 3px 0 var(--accent); }
  .grip { width: 10px; height: 6px; flex: none; border-block: 1px solid var(--muted); }
</style>
