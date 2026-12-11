// Prueba de la biblioteca en WebKit (Playwright): teclado real (Tab, ⇧Tab, orden, guardar/cancelar)
// y uno o dos discos. Solo usa fixtures de Tauri en el navegador: no toca la app ni los discos reales.
//
// Cómo correrla:
//   1. Dejar el servidor de pruebas corriendo: `bun run dev --host 127.0.0.1 --port 5187 --strictPort`.
//   2. PLAYWRIGHT_CORE=<nombre o ruta de playwright-core> node scripts/test-library-ui.cjs
//   3. PENAPP_TEST_URL=http://127.0.0.1:5187 es el valor por defecto; cambialo si el servidor está en otro puerto.
// El WebKit de Playwright tiene que estar instalado (`playwright-core install webkit`).
const assert = require('node:assert/strict')

const URL = process.env.PENAPP_TEST_URL || 'http://127.0.0.1:5187'

function loadWebkit() {
  try {
    return require(process.env.PLAYWRIGHT_CORE || 'playwright-core').webkit
  } catch {
    throw new Error('No encuentro playwright-core: definí PLAYWRIGHT_CORE con su nombre o ruta.')
  }
}

async function openApp(browser, names) {
  const page = await browser.newPage()
  const errors = []
  page.on('pageerror', e => errors.push(e.message))
  await page.addInitScript(names => {
    const drives = names.map((name, i) => ({ id: name, name, root: '/prueba/' + name, free: 100, status: i ? 'disconnected' : 'connected' }))
    const projects = names.map(name => ({
      id: name, name: name + ' app', drive_id: name, dir: name,
      repos: ['mac', 'drive'].map(location => ({ path: location, location, setup: { type: 'idle' }, worktrees: 0 })),
    }))
    const view = { drives, drive: drives[0], projects, mac_free: 200, queue: [], notices: [], vault: [], theme: 'auto', excludes: { dirs: [], files: [] } }
    window.__calls = []
    window.__TAURI_INTERNALS__ = {
      transformCallback: () => 0,
      invoke: async (cmd, args) => {
        window.__calls.push([cmd, args])
        if (cmd === 'get_view') return view
        if (cmd === 'reorder_projects') view.projects = args.ids.map(id => projects.find(p => p.id === id))
        if (cmd === 'repos_size') return 200
        return 0
      },
    }
  }, names)
  await page.goto(URL).catch(() => { throw new Error(`No responde ${URL}: levantá el servidor de pruebas (bun run dev).`) })
  await page.locator('#column-drive').waitFor()
  return { page, errors }
}

const calls = (page, cmd) => page.evaluate(c => window.__calls.filter(([n]) => n === c).map(([, a]) => a), cmd)

// Recorre con Tab/⇧Tab reales y exige que cada control enfocable visible y habilitado aparezca.
async function tabWalk(page, backward) {
  const expected = await page.evaluate(() => {
    window.__tk ??= 0
    // showModal vuelve inertes al resto sin atributo [inert]: con un diálogo abierto se mide solo dentro.
    const root = document.querySelector('dialog[open]') ?? document.body
    return Array.from(root.querySelectorAll('button, input, select, textarea, a[href], [tabindex]'))
      .filter(el => el.tabIndex >= 0 && !el.matches(':disabled') && !el.closest('[inert]')
        && el.getClientRects().length && getComputedStyle(el).visibility === 'visible')
      .map(el => {
        el.dataset.tk ||= 'c' + ++window.__tk
        return { tk: el.dataset.tk, label: el.getAttribute('aria-label') || el.textContent.trim().slice(0, 40) || el.tagName }
      })
  })
  const seen = new Set()
  for (let i = 0; i < expected.length + 2; i++) {
    await page.keyboard.press(backward ? 'Shift+Tab' : 'Tab')
    seen.add(await page.evaluate(() => document.activeElement?.dataset.tk ?? document.activeElement?.tagName))
  }
  const missing = expected.filter(c => !seen.has(c.tk)).map(c => c.label)
  assert.deepEqual(missing, [], `${backward ? '⇧Tab' : 'Tab'} no llega a: ${missing.join(', ')}`)
  return expected.length
}

async function tabTo(page, locator) {
  for (let i = 0; i < 60; i++) {
    if (await locator.first().evaluate(el => el === document.activeElement).catch(() => false)) return
    await page.keyboard.press('Tab')
  }
  throw new Error(`Tab no llega a ${locator}`)
}

async function twoDisks(browser) {
  const { page, errors } = await openApp(browser, ['Trabajo', 'Personal'])
  const drive = page.locator('#column-drive')
  const traer = drive.getByRole('button', { name: /^Traer/ })
  await page.getByRole('button', { name: /Expulsar/ }).waitFor()
  assert.equal(await page.getByRole('button', { name: /Expulsar/ }).count(), 1, 'Expulsar aparece con el disco principal')
  await tabWalk(page, false)
  await tabWalk(page, true)

  await tabTo(page, traer)
  await page.keyboard.press('Space')
  await page.waitForFunction(() => window.__calls.some(([c]) => c === 'enqueue'))
  assert.deepEqual((await calls(page, 'enqueue')).map(a => a.project), ['Trabajo'], 'Traer del disco principal usa su proyecto')

  await page.getByRole('combobox', { name: 'Pendrive visible' }).selectOption('Personal')
  assert.equal(await drive.locator('article').count(), 1)
  assert(await drive.getByText('Personal app', { exact: true }).isVisible())
  assert.equal(await page.getByRole('button', { name: /Expulsar/ }).count(), 0, 'no se expulsa un disco no principal')
  assert.equal(await page.locator('#new-project').isDisabled(), true, '+ Proyecto solo en el disco principal')
  assert.equal(await page.locator('#settings').isDisabled(), true, 'Ajustes solo en el disco principal')
  assert.equal(await page.getByRole('button', { name: 'Vault', exact: true }).isDisabled(), true, 'Vault solo en el disco principal')
  assert.equal(await traer.isDisabled(), true, 'Traer del disco desconectado queda deshabilitado')
  await tabWalk(page, false)
  await tabWalk(page, true)
  assert.equal((await calls(page, 'enqueue')).length, 1, 'cambiar de disco no dispara traslados')
  assert.deepEqual(errors, [])
  console.log('OK: dos discos, Tab/⇧Tab alcanza todos los controles, acciones primarias sin cruzar.')
  await page.close()
}

async function oneDisk(browser) {
  const { page, errors } = await openApp(browser, ['Trabajo'])
  assert.equal(await page.locator('select[aria-label="Pendrive visible"]').count(), 0, 'un solo disco no muestra selector')
  assert.equal(await page.locator('#column-drive h2').textContent(), 'Trabajo')
  await page.getByRole('button', { name: /Expulsar/ }).waitFor()
  await tabWalk(page, false)
  await tabWalk(page, true)
  assert.deepEqual(errors, [])
  console.log('OK: un disco sin selector, Tab/⇧Tab alcanza todos los controles.')
  await page.close()
}

async function orderKeyboard(browser) {
  const { page, errors } = await openApp(browser, ['Trabajo', 'Personal'])
  const list = page.getByRole('listbox', { name: 'Orden de los proyectos' })
  const dialog = page.getByRole('dialog', { name: 'Ordenar proyectos' })

  await tabTo(page, page.locator('#order-projects'))
  await page.keyboard.press('Enter')
  await dialog.waitFor()
  await tabTo(page, list)
  await page.keyboard.press('ArrowDown')
  await page.keyboard.press('Alt+ArrowUp')
  await page.keyboard.press('Enter')
  await dialog.waitFor({ state: 'hidden' })
  assert.deepEqual(await calls(page, 'reorder_projects'), [{ ids: ['Personal', 'Trabajo'] }], 'Enter guarda el orden nuevo')

  await page.keyboard.press('Meta+Shift+o')
  await dialog.waitFor()
  await page.keyboard.press('ArrowDown')
  await page.keyboard.press('Alt+ArrowUp')
  await tabTo(page, page.getByRole('button', { name: 'Cancelar', exact: true }))
  await page.keyboard.press('Space')
  await dialog.waitFor({ state: 'hidden' })

  await page.keyboard.press('Meta+Shift+o')
  await dialog.waitFor()
  await page.keyboard.press('ArrowDown')
  await page.keyboard.press('Alt+ArrowUp')
  await page.keyboard.press('Escape')
  await dialog.waitFor({ state: 'hidden' })
  assert.equal((await calls(page, 'reorder_projects')).length, 1, 'Cancelar y Esc no guardan')

  await page.keyboard.press('Meta+Shift+o')
  await dialog.waitFor()
  await tabWalk(page, false)
  await tabWalk(page, true)
  await page.keyboard.press('Escape')
  assert.deepEqual(errors, [])
  console.log('OK: orden con teclado (↑↓, ⌥↑, Enter guarda; Cancelar y Esc no guardan), Tab/⇧Tab dentro del diálogo.')
  await page.close()
}

;(async () => {
  const webkit = loadWebkit()
  const browser = await webkit.launch()
  try {
    await twoDisks(browser)
    await oneDisk(browser)
    await orderKeyboard(browser)
    const fixture = await browser.newPage()
    await fixture.goto(`${URL}/scripts/order-dialog.test.html`)
    await fixture.waitForFunction(() => document.querySelector('#result')?.textContent !== 'Ejecutando…')
    assert.equal(await fixture.locator('#result').textContent(), 'OK', 'arrastre y reintento de guardado')
    console.log('OK: arrastrar, conservar el foco y reintentar después de un error.')
  } finally {
    await browser.close()
  }
})().catch(e => {
  console.error(e)
  process.exitCode = 1
})
