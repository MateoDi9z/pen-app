/** WKWebView puede saltar los botones con Tab según la configuración de macOS. */
export function tabWithin(root: HTMLElement, event: KeyboardEvent) {
  if (event.key !== 'Tab' || event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) return
  const controls = Array.from(root.querySelectorAll<HTMLElement>('button, input, select, textarea, a[href], [tabindex]'))
    .filter(el => el.tabIndex >= 0 && !el.matches(':disabled') && !el.closest('[inert]')
      && el.getClientRects().length && getComputedStyle(el).visibility === 'visible')
  if (!controls.length) return
  event.preventDefault()
  const current = controls.indexOf(document.activeElement as HTMLElement)
  const next = event.shiftKey ? controls[current - 1] ?? controls.at(-1) : controls[current + 1] ?? controls[0]
  next?.focus()
}

export const isMac = navigator.userAgent.includes('Mac')
/** El modificador de los atajos: ⌘ en macOS, Ctrl en Windows y Linux. */
export const modKey = (e: KeyboardEvent) => (isMac ? e.metaKey : e.ctrlKey)
export const MOD = isMac ? '⌘' : 'Ctrl+'
export const SHIFT = isMac ? '⇧' : 'Shift+'
