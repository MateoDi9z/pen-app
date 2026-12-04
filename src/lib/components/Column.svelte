<script lang="ts">
  import { openRoot } from '../api'
  import { humanBytes } from '../format'
  import { store } from '../store.svelte'
  import ProjectCard from './ProjectCard.svelte'

  let { side }: { side: 'mac' | 'drive' } = $props()

  const v = $derived(store.view)
  const connected = $derived(v?.drive.status === 'connected')
  const off = $derived(side === 'drive' && !connected)
  const free = $derived(side === 'mac' ? v?.mac_free : v?.drive.free)
  const title = $derived(
    `${side === 'mac' ? 'EN ESTA MAC' : (v?.drive.name ?? '').toUpperCase()}${free == null ? '' : ` · ${humanBytes(free)} libres`}`,
  )
  const mine = (loc: string) => (side === 'mac' ? loc === 'mac' || loc === 'both' : loc === 'drive' || loc === 'missing')
  const projects = $derived(
    (v?.projects ?? []).filter((p) => p.repos.some((r) => mine(r.location))),
  )
</script>

<section class:off class:drive={side === 'drive'}>
  <div class="title">
    <h2>{title}</h2>
    {#if !off}
      <button
        class="link"
        title="Abrir la carpeta de proyectos en Finder"
        aria-label="Abrir la carpeta de proyectos en Finder"
        onclick={() => openRoot(side === 'mac').catch((e) => store.notices.push(String(e)))}
      >
        <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
          <path d="M1.5 3.5h4l1.5 1.5h7.5v8h-13z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" />
        </svg>
      </button>
    {/if}
  </div>
  {#if off}
    <p class="warn">El pendrive no está conectado.</p>
  {/if}
  {#each projects as p (p.id)}
    <ProjectCard project={p} {side} repos={p.repos.filter((r) => mine(r.location))} disabled={!connected} />
  {/each}
</section>

<style>
  section { padding: 8px 16px; overflow: auto; display: flex; flex-direction: column; gap: 8px; }
  section.drive { border-left: 1px solid var(--border); }
  .title { display: flex; align-items: center; gap: 8px; }
  .title button { display: inline-flex; }
  h2 { margin: 0; font-size: 11px; font-weight: 600; color: var(--muted); letter-spacing: 0.04em; }
  .warn { margin: 0; color: var(--muted); }
  .off { opacity: 0.6; }
</style>
