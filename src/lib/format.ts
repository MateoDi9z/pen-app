// Mismo formato que `human_bytes` del backend (base 1024).
export function humanBytes(n: number): string {
  const KB = 1 << 10, MB = 1 << 20, GB = 2 ** 30
  if (n < KB) return `${n} B`
  if (n < MB) return `${Math.floor(n / KB)} KB`
  if (n < GB) return `${Math.floor(n / MB)} MB`
  return `${(n / GB).toFixed(1)} GB`.replace('.', ',')
}

export function relativeFolder(path: string, root: string): string | null {
  if (/^(?:[a-z]:|\\\\)/i.test(root)) {
    path = path.replaceAll('\\', '/')
    root = root.replaceAll('\\', '/')
  }
  const prefix = root.replace(/\/+$/, '') + '/'
  return path.startsWith(prefix) ? path.slice(prefix.length).replace(/\/+$/, '') || null : null
}
