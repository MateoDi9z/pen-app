<script lang="ts">
  import * as api from '../api'
  import { humanBytes } from '../format'
  import { isVault, jobLabel, store } from '../store.svelte'

  const words = { scanning: 'Revisando', copying: 'Copiando', verifying: 'Verificando', finishing: 'Terminando', cleaning: 'Limpiando pendrive', deleting: 'Borrando' }
  const a = $derived(store.activity)
  const job = $derived(a?.job ?? store.current)
  const deleting = $derived(a?.progress.phase === 'deleting')

  function eta(s: number) {
    if (s < 1) return '< 1 s'
    return s < 60 ? `${Math.round(s)} s` : `${Math.round(s / 60)} min`
  }
  const dir = (k: typeof a extends null ? never : NonNullable<typeof a>['job']['kind']) =>
    k === 'bring' ? ' → equipo' : k === 'clean' ? '' : ' → pendrive'
  const vaultWords = { archive: 'Archivando en Vault', restore: 'Restaurando de Vault', vault_retry: 'Reintentando Vault de' } as Record<string, string>
  const queued = (j: (typeof store.queue)[number]) =>
    j.kind === 'clean' ? `limpiar ${jobLabel(j)}` : isVault(j) ? `${vaultWords[j.kind as string]} ${jobLabel(j)}` : jobLabel(j)
  const fail = (e: unknown) => store.notices.push(String(e))
</script>

<div class="bar">
  <div class="row">
    {#if job}
      <span class="what">
        {#if deleting}
          Borrando {jobLabel(job)} del equipo
        {:else if isVault(job)}
          {queued(job)}
        {:else}
          {job.kind === 'clean' ? words.cleaning : a ? words[a.progress.phase] : words.scanning}
          {jobLabel(job)}{dir(job.kind)}
        {/if}
      </span>
      {#if deleting || isVault(job)}
        <progress></progress>
      {:else if a}
        <progress max={a.progress.bytes_total || 1} value={a.progress.bytes_done}></progress>
        <span class="muted nums">
          {humanBytes(a.progress.bytes_done)} / {humanBytes(a.progress.bytes_total)}
          {#if a.speed > 0}· {humanBytes(a.speed)}/s{/if}
          {#if a.eta !== null}· {eta(a.eta)}{/if}
        </span>
      {/if}
      {#if !isVault(job)}<button class="link" onclick={() => api.cancelCurrent().catch(fail)} aria-label="Cancelar {jobLabel(job)}">✕</button>{/if}
    {:else}
      <span class="muted">Sin actividad</span>
    {/if}
    <button class="link logs" aria-expanded={store.logs.open} aria-controls={store.logs.open ? 'panel-logs' : undefined} onclick={() => (store.logs.open = !store.logs.open)}>
      ver logs {store.logs.open ? '▴' : '▾'}
    </button>
  </div>
  {#if store.queue.length}
    <div class="row muted">
      En cola:
      {#each store.queue as j (j.id)}
        <span class="q">
          {queued(j)}
          <button class="link" onclick={() => api.dequeue(j.id).catch(fail)} aria-label="Quitar {queued(j)} de la cola">✕</button>
        </span>
      {/each}
    </div>
  {/if}
</div>

<style>
  .bar { border-top: 1px solid var(--border); background: var(--surface); padding: 6px 16px; display: flex; flex-direction: column; gap: 4px; }
  .row { display: flex; align-items: center; gap: 12px; min-height: 22px; }
  .what { font-weight: 500; white-space: nowrap; }
  progress { flex: 1; min-width: 80px; height: 4px; accent-color: var(--accent); }
  .nums { white-space: nowrap; font-variant-numeric: tabular-nums; }
  .muted { color: var(--muted); }
  .logs { margin-left: auto; }
  .q { display: inline-flex; gap: 4px; margin-right: 8px; }
</style>
