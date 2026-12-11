<script lang="ts">
  import { ask } from '@tauri-apps/plugin-dialog'
  import logo from '../../assets/logo.svg'
  import { driveHolders, ejectDrive, forceEject } from '../api'
  import { installUpdate, refresh, store, visibleDrive } from '../store.svelte'

  let ejecting = $state(false)
  /** Aparece "Forzar…" recién cuando expulsar falló. */
  let canForce = $state(false)
  $effect(() => {
    if (d?.status === 'disconnected') canForce = false
  })
  const busy = $derived(!!store.current || store.queue.length > 0)

  async function eject() {
    const name = d?.name ?? 'El pendrive'
    ejecting = true
    try {
      await ejectDrive()
      store.notices.push(`✓ Ya podés sacar ${name}.`)
    } catch (e) {
      store.notices.push(String(e))
      canForce = true
    } finally {
      ejecting = false
      refresh()
    }
  }

  async function force() {
    const name = d?.name ?? 'el pendrive'
    ejecting = true
    try {
      const hs = await driveHolders()
      const where = (p: string | null) => (p ? ` — ${p.replace(/^\/Volumes\/[^/]+\/?/, '') || 'raíz del disco'}` : '')
      const list = hs.slice(0, 12).map((h) => `• ${h.name || '?'} (PID ${h.pid})${where(h.path)}`).join('\n')
      const more = hs.length > 12 ? `\n… y ${hs.length - 12} más` : ''
      const msg = hs.length
        ? `Estos procesos están usando ${name} y se van a cerrar. Lo que no esté guardado en ellos se pierde.\n\n${list}${more}`
        : `No encuentro procesos tuyos usando ${name}: puede ser uno del sistema (como Spotlight). ¿Probar expulsar igual?`
      const ok = await ask(msg, {
        title: 'Forzar expulsión',
        kind: 'warning',
        okLabel: hs.length ? 'Cerrar y expulsar' : 'Expulsar',
        cancelLabel: 'Cancelar',
      })
      if (!ok) return
      await forceEject(hs.map((h) => h.pid))
      store.notices.push(`✓ Ya podés sacar ${name}.`)
      canForce = false
    } catch (e) {
      store.notices.push(String(e))
    } finally {
      ejecting = false
      refresh()
    }
  }

  const d = $derived(visibleDrive())
  const primary = $derived(d != null && d.id === store.view?.drive.id)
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
  {#if store.update}
    <button class="primary" disabled={store.updating || busy} title={busy ? 'Hay traslados en curso: esperá a que terminen.' : ''} onclick={installUpdate}>
      {store.updating ? 'Actualizando…' : `⬆ Actualizar a v${store.update}`}
    </button>
  {/if}
  {#if primary && d && d.status !== 'disconnected'}
    <button
      disabled={ejecting || busy}
      title={busy ? 'Hay traslados en curso: esperá a que terminen.' : `Expulsar ${d.name}`}
      onclick={eject}
    >{ejecting ? 'Expulsando…' : '⏏ Expulsar'}</button>
    {#if canForce}
      <button class="danger" disabled={ejecting || busy} title="Cerrar lo que está usando {d.name} y expulsarlo" onclick={force}>Forzar…</button>
    {/if}
  {/if}
  <button id="new-project" disabled={!primary} title={primary ? 'Agregar proyecto (⌘N)' : 'Por ahora se pueden crear proyectos en el disco principal'} onclick={() => (store.dialog = { kind: 'project', id: null })}>+ Proyecto</button>
  <button id="order-projects" disabled={(store.view?.projects.length ?? 0) < 2} aria-label="Ordenar proyectos" title="Ordenar proyectos (⌘⇧O)" onclick={() => (store.dialog = { kind: 'order' })}>Ordenar</button>
  <button disabled={!primary} title={primary ? 'Abrir Vault' : 'Vault está disponible para el disco principal'} onclick={() => (store.dialog = { kind: 'vault' })}>Vault</button>
  <button id="settings" disabled={!primary} onclick={() => (store.dialog = { kind: 'settings' })} aria-label="Ajustes" title="Ajustes (⌘,)">⚙</button>
  <button id="shortcuts" disabled={!store.view} onclick={() => (store.dialog = { kind: 'shortcuts' })} aria-label="Atajos de teclado" title="Atajos de teclado (?)">?</button>
</header>

<style>
  header { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; padding: 8px 16px; border-bottom: 1px solid var(--border); }
  strong { flex: 1; }
  .pill { color: var(--muted); }
  .danger { color: var(--danger); }
  img { display: block; margin: -4px -2px; }
  .pill.ok { color: var(--ok); }
</style>
