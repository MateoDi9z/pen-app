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

  onMount(() => {
    start()
  })

  const empty = $derived(store.view !== null && store.view.projects.length === 0)
</script>

<div class="app">
  <Header />
  {#if store.view === null}
    <p class="center muted">{store.error ?? 'Cargando…'}</p>
  {:else if empty}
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
    {#if store.dialog?.kind === 'project'}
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
</style>
