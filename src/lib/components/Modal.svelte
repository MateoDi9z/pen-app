<script lang="ts">
  import { onMount, type Snippet } from 'svelte'
  import { tabWithin } from '../keyboard'

  let { title, onclose, children, footer }: {
    title: string
    onclose: () => void
    children: Snippet
    footer: Snippet
  } = $props()

  let box: HTMLDialogElement
  onMount(() => {
    const opener = document.activeElement
    box.showModal()
    return () => {
      box.close()
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus({ preventScroll: true })
    }
  })

  function cancel(event: Event) {
    event.preventDefault()
    onclose()
  }

</script>

<dialog class="box" aria-label={title} bind:this={box} oncancel={cancel} onkeydown={e => tabWithin(box, e)}>
  <h2>{title}</h2>
  <div class="body">{@render children()}</div>
  <div class="foot">{@render footer()}</div>
</dialog>

<style>
  .box::backdrop { background: rgba(0, 0, 0, 0.4); }
  .box { background: var(--bg); color: var(--text); border: 1px solid var(--border); border-radius: 8px; width: min(640px, calc(100vw - 32px)); max-height: calc(100vh - 32px); padding: 16px; }
  .box[open] { display: flex; flex-direction: column; gap: 8px; }
  h2 { margin: 0; font-size: 15px; }
  .body { overflow: auto; display: flex; flex-direction: column; gap: 8px; min-height: 0; margin: -4px; padding: 4px; }
  .foot { display: flex; gap: 8px; justify-content: flex-end; align-items: center; }
  .box :global(input[type='text']), .box :global(textarea) { font: inherit; color: var(--text); background: var(--surface); border: 1px solid var(--border); border-radius: 6px; padding: 4px 8px; user-select: text; min-width: 0; }
  .box :global(.err) { color: var(--danger); margin: 0; user-select: text; }
  .box :global(.muted) { color: var(--muted); }
  .box :global(button.danger) { color: var(--danger); }
</style>
