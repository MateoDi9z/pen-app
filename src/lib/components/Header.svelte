<script lang="ts">
  import logo from '../../assets/logo.svg'
  import { ejectDrive } from '../api'
  import { refresh, store } from '../store.svelte'

  let ejecting = $state(false)
  const busy = $derived(!!store.current || store.queue.length > 0)

  async function eject() {
    const name = d?.name ?? 'El pendrive'
    ejecting = true
    try {
      await ejectDrive()
      store.notices.push(`✓ Ya podés sacar ${name}.`)
    } catch (e) {
      store.notices.push(String(e))
    } finally {
      ejecting = false
      refresh()
    }
  }

  const d = $derived(store.view?.drive)
  const pill = $derived(
    !d ? '' :
    d.status === 'connected' ? `● ${d.name} conectado` :
    d.status === 'disconnected' ? `○ ${d.name} no está conectado` :
    `No encuentro ${d.root} en ${d.name}`,
  )
</script>

<header>
  <img src={logo} alt="" width="22" height="22" />
  <strong>PENAPP</strong>
  <span class="pill" class:ok={d?.status === 'connected'}>{pill}</span>
  {#if d?.status !== 'disconnected' && d}
    <button
      disabled={ejecting || busy}
      title={busy ? 'Hay traslados en curso: esperá a que terminen.' : `Expulsar ${d.name}`}
      onclick={eject}
    >{ejecting ? 'Expulsando…' : '⏏ Expulsar'}</button>
  {/if}
  <button onclick={() => (store.dialog = { kind: 'project', id: null })}>+ Proyecto</button>
  <button onclick={() => (store.dialog = { kind: 'settings' })} aria-label="Ajustes">⚙</button>
</header>

<style>
  header { display: flex; align-items: center; gap: 8px; padding: 8px 16px; border-bottom: 1px solid var(--border); }
  strong { flex: 1; }
  .pill { color: var(--muted); }
  img { display: block; margin: -4px -2px; }
  .pill.ok { color: var(--ok); }
</style>
