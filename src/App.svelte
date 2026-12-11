<script lang="ts">
  import { onMount } from 'svelte'
  import { start, store } from './lib/store.svelte'
  import Header from './lib/components/Header.svelte'
  import Column from './lib/components/Column.svelte'
  import Toasts from './lib/components/Toasts.svelte'
  import LogsPanel from './lib/components/LogsPanel.svelte'
  import ActivityBar from './lib/components/ActivityBar.svelte'
  import ProjectDialog from './lib/components/ProjectDialog.svelte'
  import SettingsDialog from './lib/components/SettingsDialog.svelte'
  import ConflictDialog from './lib/components/ConflictDialog.svelte'
  import BothDialog from './lib/components/BothDialog.svelte'
  import VaultDialog from './lib/components/VaultDialog.svelte'
  import WorktreesDialog from './lib/components/WorktreesDialog.svelte'
  import OrderDialog from './lib/components/OrderDialog.svelte'
  import Modal from './lib/components/Modal.svelte'
  import { isMac, MOD, modKey, SHIFT, tabWithin } from './lib/keyboard'

  onMount(() => {
    start()
  })

  const empty = $derived(store.view !== null && store.view.projects.length === 0)

  function shortcut(e: KeyboardEvent) {
    if (!store.view || store.dialog || e.defaultPrevented || e.isComposing) return
    if (e.key === 'Tab') return tabWithin(document.body, e)
    if (e.repeat || e.altKey || (isMac ? e.ctrlKey : e.metaKey)) return
    const mod = modKey(e)
    const target = e.target instanceof HTMLElement ? e.target : null
    if (target?.closest('input:not([type=checkbox]), textarea, [contenteditable=true]')) return
    const key = e.key.toLowerCase()
    if (!mod && !e.shiftKey && (key === 'j' || key === 'k') && target?.closest('article')) {
      const projects = Array.from(target.closest('section')?.querySelectorAll<HTMLButtonElement>('article .name') ?? [])
      const index = projects.findIndex(button => button.closest('article')?.contains(target))
      if (index < 0) return
      e.preventDefault()
      projects[index + (key === 'j' ? 1 : -1)]?.focus()
      return
    }
    if (mod && !e.shiftKey && (key === '1' || key === '2')) {
      const column = document.getElementById(key === '1' ? 'column-mac' : 'column-drive')
      if (!column) return
      e.preventDefault()
      const first = column.querySelector<HTMLElement>('select, .name') ?? column
      first.focus()
      return
    }
    let id: string
    if (!mod && key === '?') id = 'shortcuts'
    else if (mod && !e.shiftKey && key === 'n') id = 'new-project'
    else if (mod && !e.shiftKey && key === ',') id = 'settings'
    else if (mod && e.shiftKey && key === 'o') id = 'order-projects'
    else return
    e.preventDefault()
    document.getElementById(id)?.click()
  }
</script>

<svelte:window onkeydown={shortcut} />
<div class="app">
  <Header />
  {#if store.view === null}
    <p class="center muted">{store.error ?? 'Cargando…'}</p>
  {:else if empty && store.view.drives.length === 1}
    <div class="center">
      <p>Todavía no hay proyectos</p>
      <button class="primary" onclick={() => (store.dialog = { kind: 'project', id: null })}>
        Agregar proyecto
      </button>
    </div>
  {:else}
    <main>
      <Column side="mac" />
      <Column side="drive" />
    </main>
  {/if}
  <!-- los avisos se apoyan arriba de la barra de abajo, mida lo que mida -->
  <div class="bottom">
    <Toasts />
    <LogsPanel />
    <ActivityBar />
  </div>
  {#if store.view}
    {#if store.dialog?.kind === 'order'}
      <OrderDialog />
    {:else if store.dialog?.kind === 'shortcuts'}
      <Modal title="Atajos de teclado" onclose={() => store.dialog = null}>
        <dl class="shortcuts">
          <dt>Recorrer controles</dt><dd>Tab / {SHIFT}Tab</dd>
          <dt>Activar un botón o marcar un repo</dt><dd>Espacio</dd>
          <dt>Ir al equipo / al pendrive</dt><dd>{MOD}1 / {MOD}2</dd>
          <dt>Proyecto siguiente / anterior en la columna</dt><dd>J / K</dd>
          <dt>Nuevo proyecto</dt><dd>{MOD}N</dd>
          <dt>Ordenar proyectos</dt><dd>{MOD}{SHIFT}O</dd>
          <dt>Ajustes</dt><dd>{MOD},</dd>
          <dt>Cerrar un diálogo</dt><dd>Esc</dd>
          <dt>Ver estos atajos</dt><dd>?</dd>
        </dl>
        {#snippet footer()}<button onclick={() => store.dialog = null}>Cerrar</button>{/snippet}
      </Modal>
    {:else if store.dialog?.kind === 'project'}
      {#key store.dialog.id}<ProjectDialog />{/key}
    {:else if store.dialog?.kind === 'settings'}
      <SettingsDialog />
    {:else if store.dialog?.kind === 'conflicts'}
      <ConflictDialog project={store.dialog.project} repo={store.dialog.repo} />
    {:else if store.dialog?.kind === 'vault'}
      <VaultDialog />
    {:else if store.dialog?.kind === 'both'}
      <BothDialog project={store.dialog.project} repo={store.dialog.repo} />
    {:else if store.dialog?.kind === 'worktrees'}
      <WorktreesDialog project={store.dialog.project} repo={store.dialog.repo} mac={store.dialog.mac} />
    {/if}
  {/if}
</div>

<style>
  .app { display: flex; flex-direction: column; height: 100%; }
  main { flex: 1; min-height: 0; display: grid; grid-template-columns: 1fr 1fr; }
  .center { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 8px; }
  .muted { color: var(--muted); }
  .bottom { position: relative; }
  .shortcuts { display: grid; grid-template-columns: 1fr auto; gap: 8px 24px; margin: 0; }
  .shortcuts dd { margin: 0; font-family: ui-monospace, monospace; text-align: right; }
</style>
