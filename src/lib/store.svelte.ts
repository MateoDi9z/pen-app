import { ask } from '@tauri-apps/plugin-dialog'
import * as api from './api'
import { isPermissionGranted, requestPermission, sendNotification } from '@tauri-apps/plugin-notification'
import type { Event, JobInfo, JobResult, Progress, RepoKey, View } from './api'

export type Dialog =
  | { kind: 'order' | 'shortcuts' }
  | { kind: 'both'; project: string; repo: string }
  | { kind: 'conflicts'; project: string; repo: string }
  | { kind: 'project'; id: string | null }
  | { kind: 'settings'; welcome?: boolean }
  | { kind: 'vault' }
  | { kind: 'log'; project: string; repo: string }
  | { kind: 'worktrees'; project: string; repo: string; mac: boolean }

export const keyOf = (k: RepoKey) => `${k.project}/${k.repo}`

// Estado global (un solo objeto: los módulos no pueden reasignar `$state` exportado).
export const store = $state({
  view: null as View | null,
  selectedDriveId: null as string | null,
  error: null as string | null,
  /** `<lado>:<project>` -> rutas de repo marcadas. */
  selection: {} as Record<string, string[]>,
  /** por id de trabajo */
  progress: {} as Record<number, Progress>,
  /** trabajo en curso (JobStarted) */
  current: null as JobInfo | null,
  queue: [] as JobInfo[],
  notices: [] as string[],
  /** `<project>/<repo>` -> últimas 200 líneas de la preparación */
  setupLines: {} as Record<string, string[]>,
  /** `<project>/<repo>` -> resultado del último trabajo terminado */
  lastResult: {} as Record<string, JobResult>,
  dialog: null as Dialog | null,
  /** transferencia en curso con velocidad (B/s) y ETA (s); solo cambia al llegar `Progress` */
  activity: null as { job: JobInfo; progress: Progress; speed: number; eta: number | null } | null,
  /** panel de logs: abierto y repo elegido (`<project>/<repo>`) */
  logs: { open: false, key: null as string | null },
  /** permiso de notificaciones, cacheado tras pedirlo una vez */
  notifGranted: null as boolean | null,
  /** versión publicada más nueva que la instalada, si hay */
  update: null as string | null,
  updating: false,
})

export function visibleDrive() {
  const v = store.view
  return v?.drives.find(d => d.id === store.selectedDriveId) ?? v?.drive
}

let sample: { jobId: number; bytes: number; t: number } | null = null

function updateActivity(job: JobInfo, progress: Progress) {
  const prev = store.activity?.job.id === job.id ? store.activity : null
  let speed = prev?.speed ?? 0
  if (progress.phase === 'copying') {
    const now = performance.now()
    if (sample?.jobId !== job.id) sample = { jobId: job.id, bytes: progress.bytes_done, t: now }
    else if (now - sample.t >= 50) {
      const inst = Math.max(0, progress.bytes_done - sample.bytes) / ((now - sample.t) / 1000)
      speed = speed > 0 ? 0.3 * inst + 0.7 * speed : inst
      sample = { jobId: job.id, bytes: progress.bytes_done, t: now }
    }
  }
  const eta = progress.phase === 'copying' && speed > 0 ? Math.max(0, progress.bytes_total - progress.bytes_done) / speed : null
  store.activity = { job, progress, speed, eta }
}

export function projectName(id: string) {
  return store.view?.projects.find((p) => p.id === id)?.name ?? store.view?.vault.find((z) => z.id === id)?.name ?? id
}

/** "Proyecto/repo" con el nombre del repo si tiene uno. */
export function repoLabel(k: RepoKey) {
  const r = store.view?.projects.find((p) => p.id === k.project)?.repos.find((r) => r.path === k.repo)
  return `${projectName(k.project)}/${r?.name ?? k.repo}`
}

async function notify(job: JobInfo, result: JobResult) {
  if (document.hasFocus()) return
  const name = jobLabel(job)
  let body: string | null = null
  if (result.type === 'error') body = result.message
  else if (result.type === 'conflicts') body = `${name}: hay conflictos, resolvelos en PENAPP`
  else if (result.type === 'ok' && job.kind === 'bring') body = `${name} ya está en el equipo`
  else if (result.type === 'ok' && job.kind === 'archive') body = `${name} quedó archivado en Vault`
  else if (result.type === 'ok' && job.kind === 'restore') body = `${name} volvió de Vault al pendrive`
  else if (result.type === 'ok' && typeof job.kind === 'object') body = `${name} volvió al pendrive`
  if (!body) return
  try {
    if (store.notifGranted === null) {
      store.notifGranted = (await isPermissionGranted()) || (await requestPermission()) === 'granted'
    }
    if (store.notifGranted) sendNotification({ title: 'PENAPP', body })
  } catch {
    // sin notificaciones no pasa nada
  }
}

export const isVault = (j: JobInfo) => j.kind === 'archive' || j.kind === 'restore' || j.kind === 'vault_retry'
/** Id de Vault de un job: el proyecto (`repo` vacío) o `proyecto/repo`. */
export const vaultId = (j: JobInfo) => (j.repo.repo ? `${j.repo.project}/${j.repo.repo}` : j.repo.project)
export const jobLabel = (j: JobInfo) => (isVault(j) && !j.repo.repo ? projectName(j.repo.project) : repoLabel(j.repo))

let inFlight = false
let again = false

/** Coalesce: con una en vuelo, se corre exactamente una más al terminar. */
export async function refresh(): Promise<void> {
  if (inFlight) {
    again = true
    return
  }
  inFlight = true
  try {
    do {
      again = false
      try {
        const v = await api.getView()
        store.notices.push(...v.notices)
        store.queue = v.queue
        store.view = v
        store.error = null
        // primera vez: elegir las carpetas antes que nada (se repite hasta que se guarden)
        if (v.first_run && !store.dialog) store.dialog = { kind: 'settings', welcome: true }
      } catch (e) {
        store.error = String(e)
      }
    } while (again)
  } finally {
    inFlight = false
  }
}

export const dismissNotice = (i: number) => store.notices.splice(i, 1)

export function handleEvent(e: Event) {
  switch (e.type) {
    case 'progress':
      store.current ??= e.job
      store.progress[e.job.id] = e.progress
      updateActivity(e.job, e.progress)
      break
    case 'job_started':
      store.current = e.job
      sample = null
      store.activity = null
      // una limpieza no borra un "conflictos — resolver" pendiente del mismo repo
      if (e.job.kind !== 'clean') delete store.lastResult[keyOf(e.job.repo)]
      break
    case 'job_finished':
      delete store.progress[e.job.id]
      if (store.current?.id === e.job.id) store.current = null
      if (store.activity?.job.id === e.job.id) store.activity = null
      if (e.job.kind !== 'clean') store.lastResult[keyOf(e.job.repo)] = e.result
      if (e.result.type === 'conflicts' && !store.dialog) {
        store.dialog = { kind: 'conflicts', project: e.job.repo.project, repo: e.job.repo.repo }
      }
      if (e.result.type === 'error') {
        store.notices.push(`${jobLabel(e.job)}: ${e.result.message}`)
      }
      notify(e.job, e.result)
      refresh()
      break
    case 'queue_changed':
      store.queue = e.queue
      break
    case 'repos_changed':
    case 'drive_changed':
      refresh()
      break
    case 'notice':
      store.notices.push(e.message)
      break
    case 'setup_status': {
      const r = store.view?.projects
        .find((p) => p.id === e.repo.project)
        ?.repos.find((r) => r.path === e.repo.repo)
      if (r) r.setup = e.status
      break
    }
    case 'setup_log': {
      const k = keyOf(e.repo)
      store.setupLines[k] = [...(store.setupLines[k] ?? []), ...e.lines].slice(-200)
      break
    }
  }
}

export async function start() {
  await api.onEvent(handleEvent)
  window.addEventListener('focus', refresh)
  await refresh()
  checkUpdate()
}

/** Una sola consulta al abrir la app: nada de chequeos periódicos. Sin internet no hay aviso. */
async function checkUpdate() {
  if (import.meta.env.DEV) return
  store.update = await api.checkUpdate().catch(() => null)
}

/** Pregunta y, si dice que sí, instala `store.update`: la app se cierra y abre la nueva. */
export async function installUpdate() {
  if (!(await ask(`Se baja PENAPP v${store.update}, se reemplaza esta versión y se vuelve a abrir.`, { title: 'Actualizar', okLabel: 'Actualizar', cancelLabel: 'Ahora no' }))) return
  store.updating = true
  try {
    await api.updateApp()
  } catch (e) {
    store.notices.push(String(e))
  } finally {
    store.updating = false
  }
}
