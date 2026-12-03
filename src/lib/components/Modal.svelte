<script lang="ts">
  import { onMount, type Snippet } from 'svelte'

  let { title, onclose, children, footer }: {
    title: string
    onclose: () => void
    children: Snippet
    footer: Snippet
  } = $props()

  let box: HTMLElement
  onMount(() => box.querySelector<HTMLElement>('input:not([type=checkbox]), textarea, button.primary')?.focus())
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onclose()} />

<div class="overlay" role="presentation">
  <div class="box" role="dialog" aria-modal="true" aria-label={title} bind:this={box}>
    <h2>{title}</h2>
    <div class="body">{@render children()}</div>
    <div class="foot">{@render footer()}</div>
  </div>
</div>

<style>
  .overlay { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.4); display: grid; place-items: center; z-index: 10; }
  .box { background: var(--bg); border: 1px solid var(--border); border-radius: 8px; width: min(640px, calc(100vw - 32px)); max-height: calc(100vh - 32px); display: flex; flex-direction: column; gap: 8px; padding: 16px; }
  h2 { margin: 0; font-size: 15px; }
  .body { overflow: auto; display: flex; flex-direction: column; gap: 8px; min-height: 0; }
  .foot { display: flex; gap: 8px; justify-content: flex-end; align-items: center; }
  .box :global(input[type='text']), .box :global(textarea) { font: inherit; color: var(--text); background: var(--surface); border: 1px solid var(--border); border-radius: 6px; padding: 4px 8px; user-select: text; min-width: 0; }
  .box :global(.err) { color: var(--danger); margin: 0; user-select: text; }
  .box :global(.muted) { color: var(--muted); }
  .box :global(button.danger) { color: var(--danger); }
</style>
