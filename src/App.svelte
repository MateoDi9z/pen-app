<script lang="ts">
  import { onMount } from 'svelte'
  import { start, store } from './lib/store.svelte'
  import Header from './lib/components/Header.svelte'
  import Column from './lib/components/Column.svelte'
  import Toasts from './lib/components/Toasts.svelte'
  import LogsPanel from './lib/components/LogsPanel.svelte'
  import ActivityBar from './lib/components/ActivityBar.svelte'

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
  <LogsPanel />
  <ActivityBar />
  <Toasts />
</div>

<style>
  .app { display: flex; flex-direction: column; height: 100%; }
  main { flex: 1; min-height: 0; display: grid; grid-template-columns: 1fr 1fr; }
  .center { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 8px; }
  .muted { color: var(--muted); }
</style>
