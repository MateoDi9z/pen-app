<script lang="ts">
  import { ask } from '@tauri-apps/plugin-dialog'
  import logo from '../../assets/logo.svg'
  import { driveHolders, ejectDrive, forceEject, updateApp } from '../api'
  import { refresh, store } from '../store.svelte'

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

  let updating = $state(false)
  async function update() {
    if (!(await ask(`Se baja PENAPP v${store.update}, se reemplaza esta versión y se vuelve a abrir.`, { title: 'Actualizar', okLabel: 'Actualizar', cancelLabel: 'Ahora no' }))) return
    updating = true
    try {
      await updateApp() // si sale bien, la app se cierra y abre la nueva
    } catch (e) {
      store.notices.push(String(e))
    } finally {
      updating = false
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
  {#if store.update}
    <button class="primary" disabled={updating || busy} title={busy ? 'Hay traslados en curso: esperá a que terminen.' : ''} onclick={update}>
      {updating ? 'Actualizando…' : `⬆ Actualizar a v${store.update}`}
    </button>
  {/if}
  {#if d?.status !== 'disconnected' && d}
    <button
      disabled={ejecting || busy}
      title={busy ? 'Hay traslados en curso: esperá a que terminen.' : `Expulsar ${d.name}`}
      onclick={eject}
    >{ejecting ? 'Expulsando…' : '⏏ Expulsar'}</button>
    {#if canForce}
      <button class="danger" disabled={ejecting || busy} title="Cerrar lo que está usando {d.name} y expulsarlo" onclick={force}>Forzar…</button>
    {/if}
  {/if}
  <button onclick={() => (store.dialog = { kind: 'project', id: null })}>+ Proyecto</button>
  <button onclick={() => (store.dialog = { kind: 'settings' })} aria-label="Ajustes">⚙</button>
</header>

<style>
  header { display: flex; align-items: center; gap: 8px; padding: 8px 16px; border-bottom: 1px solid var(--border); }
  strong { flex: 1; }
  .pill { color: var(--muted); }
  .danger { color: var(--danger); }
  img { display: block; margin: -4px -2px; }
  .pill.ok { color: var(--ok); }
</style>
