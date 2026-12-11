import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'

export type Step = { dir: string; cmd: string }
export type Repo = { path: string; name: string | null; steps: Step[]; steps_in_worktrees: boolean }
export type Location = 'drive' | 'mac' | 'both' | 'missing'
export type DriveStatus = 'connected' | 'folder_missing' | 'disconnected'
export type SetupStatus =
  | { type: 'idle' }
  | { type: 'queued' }
  | { type: 'running'; step: number; total: number; cmd: string }
  | { type: 'done' }
  | { type: 'failed'; message: string; step: number; total: number }
export type RepoKey = { project: string; repo: string }
export type JobKind = 'bring' | 'clean' | 'archive' | 'restore' | 'vault_retry' | { return: { use_mac: boolean } }
export type JobInfo = { id: number; kind: JobKind; repo: RepoKey }
export type Phase = 'scanning' | 'copying' | 'verifying' | 'finishing' | 'cleaning' | 'deleting'
export type Progress = {
  phase: Phase
  files_done: number
  files_total: number
  bytes_done: number
  bytes_total: number
}
export type Kind =
  | { t: 'dir' }
  | { t: 'file'; size: number; mtime_s: number; mtime_ns: number; mode: number }
  | { t: 'symlink'; target: string }
export type Conflict = { path: string; base: Kind | null; mac: Kind | null; drive: Kind | null }
export type JobResult =
  | { type: 'ok' }
  | { type: 'conflicts'; conflicts: Conflict[] }
  | { type: 'error'; message: string }
  | { type: 'cancelled' }
export type Excludes = { dirs: string[]; files: string[] }
export type BranchView = { name: string; last_known: boolean }
export type RepoView = {
  path: string
  name: string | null
  location: Location
  steps: Step[]
  steps_in_worktrees: boolean
  setup: SetupStatus
  pending_clean: boolean
  branch_mac: BranchView | null
  branch_drive: BranchView | null
  worktrees: number
}
export type Worktree = { path: string; branch: string | null; missing: boolean }
export type ProjectView = {
  id: string
  drive_id: string
  name: string
  logo: string | null
  dir: string
  repos: RepoView[]
}
export type Theme = 'auto' | 'light' | 'dark'
export type VaultItem = {
  id: string
  name: string
  size: number
  has_zip: boolean
  pending: 'archivar' | 'restaurar' | null
  pending_path: string | null
}
export type DriveView = { id: string; name: string; root: string; status: DriveStatus; free: number | null }
export type View = {
  first_run: boolean
  mac_root: string
  mac_free: number
  drive: DriveView
  drives: DriveView[]
  excludes: Excludes
  theme: Theme
  projects: ProjectView[]
  vault: VaultItem[]
  queue: JobInfo[]
  notices: string[]
}
export type ScanItem = { path: string; on_mac: boolean; on_drive: boolean; steps: Step[] }
export type Event =
  | { type: 'progress'; job: JobInfo; progress: Progress }
  | { type: 'job_started'; job: JobInfo }
  | { type: 'job_finished'; job: JobInfo; result: JobResult }
  | { type: 'queue_changed'; queue: JobInfo[] }
  | { type: 'repos_changed' }
  | { type: 'notice'; message: string }
  | { type: 'setup_status'; repo: RepoKey; status: SetupStatus }
  | { type: 'setup_log'; repo: RepoKey; lines: string[] }
  | { type: 'drive_changed' }

export const getView = () => invoke<View>('get_view')
export const reorderProjects = (ids: string[]) => invoke<void>('reorder_projects', { ids })
export const saveSettings = (macRoot: string, driveName: string, driveRoot: string, excludes: Excludes) =>
  invoke<void>('save_settings', { macRoot, driveName, driveRoot, excludes })
export const migrateDrive = () => invoke<void>('migrate_drive')
export const archiveProject = (id: string) => invoke<void>('archive_project', { id })
export const retryVaultOp = (id: string) => invoke<void>('retry_vault_op', { id })
export const restoreProject = (id: string) => invoke<void>('restore_project', { id })
export const setTheme = (theme: Theme) => invoke<void>('set_theme', { theme })
export const saveProject = (id: string | null, name: string, dir: string, logoSrc: string | null) =>
  invoke<string>('save_project', { id, name, dir, logoSrc })
export const removeProject = (id: string) => invoke<void>('remove_project', { id })
export const scanProject = (id: string) => invoke<ScanItem[]>('scan_project', { id })
export const setRepos = (id: string, repos: Repo[]) => invoke<void>('set_repos', { id, repos })
export const suggestSteps = (id: string, repo: string) => invoke<Step[]>('suggest_steps', { id, repo })
export const enqueue = (kind: JobKind, project: string, repos: string[]) =>
  invoke<number[]>('enqueue', { kind, project, repos })
export const cancelCurrent = () => invoke<void>('cancel_current')
export const dequeue = (id: number) => invoke<void>('dequeue', { id })
export const resolveBoth = (project: string, repo: string, keepMac: boolean) =>
  invoke<void>('resolve_both', { project, repo, keepMac })
export const retrySetup = (project: string, repo: string) => invoke<void>('retry_setup', { project, repo })
export const cancelSetup = (project: string, repo: string) => invoke<void>('cancel_setup', { project, repo })
export const readLog = (project: string, repo: string) => invoke<string>('read_log', { project, repo })
export const updateApp = () => invoke<void>('update_app')
export const checkUpdate = () => invoke<string | null>('check_update')
export const ejectDrive = () => invoke<void>('eject_drive')
export type Holder = { pid: number; name: string; path: string | null }
export const driveHolders = () => invoke<Holder[]>('drive_holders')
export const forceEject = (pids: number[]) => invoke<void>('force_eject', { pids })
export const reposSize = (project: string, repos: string[], mac: boolean) =>
  invoke<number>('repos_size', { project, repos, mac })
export const listWorktrees = (project: string, repo: string, mac: boolean) =>
  invoke<Worktree[]>('list_worktrees', { project, repo, mac })
export const removeWorktree = (project: string, repo: string, mac: boolean, path: string) =>
  invoke<void>('remove_worktree', { project, repo, mac, path })
export const installCli = () => invoke<string>('install_cli')
export const openIn = (project: string, repo: string, mac: boolean, finder: boolean) =>
  invoke<void>('open_in', { project, repo, mac, finder })

export const cloneRepo = (id: string, url: string, mac: boolean) =>
  invoke<string>('clone_repo', { id, url, mac })
export const openRoot = (mac: boolean) => invoke<void>('open_root', { mac })

export const onEvent = (fn: (e: Event) => void): Promise<UnlistenFn> =>
  listen<Event>('penapp', (e) => fn(e.payload))
