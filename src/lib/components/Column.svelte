<script lang="ts">
  import { openRoot } from '../api'
  import { humanBytes } from '../format'
  import { store, visibleDrive } from '../store.svelte'
  import ProjectCard from './ProjectCard.svelte'

  let { side }: { side: 'mac' | 'drive' } = $props()

  const v = $derived(store.view)
  const disk = $derived(visibleDrive())
  const off = $derived(side === 'drive' && disk?.status !== 'connected')
  const free = $derived(side === 'mac' ? v?.mac_free : disk?.free)
  const mine = (loc: string) => (side === 'mac' ? loc === 'mac' || loc === 'both' : loc === 'drive' || loc === 'missing')
  const projects = $derived(
    (v?.projects ?? []).filter((p) => (side === 'mac' || p.drive_id === disk?.id) && p.repos.some((r) => mine(r.location))),
  )
</script>

<section id={'column-' + side} aria-label={side === 'mac' ? 'En esta Mac' : 'Pendrive'} tabindex="-1" class:drive={side === 'drive'}>
  <div class="title">
    {#if side === 'drive' && v && v.drives.length > 1}
      <select aria-label="Pendrive visible" value={disk?.id} onchange={(e) => store.selectedDriveId = e.currentTarget.value}>
        {#each v.drives as d (d.id)}<option value={d.id}>{d.name}</option>{/each}
      </select>
    {:else}
      <h2>{side === 'mac' ? 'En esta Mac' : disk?.name}</h2>
    {/if}
    {#if free != null}<span class="free">{humanBytes(free)} libres</span>{/if}
    {#if side === 'mac' || (!off && disk?.id === v?.drive.id)}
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
    <p class="warn">{disk?.status === 'folder_missing' ? `No encuentro la carpeta ${disk.root}.` : `${disk?.name} no está conectado.`}</p>
  {/if}
  {#each projects as p (p.id)}
    <ProjectCard project={p} {side} repos={p.repos.filter((r) => mine(r.location))} disk={v?.drives.find(d => d.id === p.drive_id)} />
  {:else}
    {#if !off}<p class="warn">{side === 'mac' ? 'No hay repos en esta Mac.' : `No hay repos en ${disk?.name}.`}</p>{/if}
  {/each}
</section>

<style>
  section { padding: 8px 16px; overflow: auto; display: flex; flex-direction: column; gap: 8px; }
  section.drive { border-left: 1px solid var(--border); }
  .title { display: flex; align-items: center; gap: 8px; }
  .title button { display: inline-flex; }
  h2, .free { margin: 0; font-size: 11px; color: var(--muted); }
  h2 { text-transform: uppercase; letter-spacing: 0.04em; }
  select { font: inherit; max-width: 60%; }
  .warn { margin: 0; color: var(--muted); }
</style>
