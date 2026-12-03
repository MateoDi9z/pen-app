import * as api from './api'
import type { Event, JobInfo, JobResult, Progress, RepoKey, View } from './api'

export type Dialog =
  | { kind: 'both'; project: string; repo: string }
  | { kind: 'conflicts'; project: string; repo: string }
  | { kind: 'project'; id: string | null }
  | { kind: 'settings' }
  | { kind: 'log'; project: string; repo: string }

export const keyOf = (k: RepoKey) => `${k.project}/${k.repo}`

// Estado global (un solo objeto: los módulos no pueden reasignar `$state` exportado).
export const store = $state({
  view: null as View | null,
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
})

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
      break
    case 'job_started':
      store.current = e.job
      delete store.lastResult[keyOf(e.job.repo)]
      break
    case 'job_finished':
      delete store.progress[e.job.id]
      if (store.current?.id === e.job.id) store.current = null
      store.lastResult[keyOf(e.job.repo)] = e.result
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
  await refresh()
}
