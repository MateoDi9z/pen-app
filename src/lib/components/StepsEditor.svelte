<script lang="ts">
  import type { Step } from '../api'

  let { steps = $bindable(), wt = $bindable(), suggest }: {
    steps: Step[]
    wt: boolean
    suggest: () => Promise<Step[]>
  } = $props()

  let error = $state('')
  async function resuggest() {
    try {
      steps = await suggest()
      error = ''
    } catch (e) {
      error = String(e)
    }
  }
</script>

<div class="steps">
  {#each steps as s, i (i)}
    <div class="step">
      <input type="text" class="dir" placeholder="carpeta" aria-label="carpeta" bind:value={s.dir} />
      <input type="text" class="cmd" placeholder="comando" aria-label="comando" bind:value={s.cmd} />
      <button class="link" aria-label="Quitar paso" onclick={() => steps.splice(i, 1)}>✕</button>
    </div>
  {/each}
  <div class="actions">
    <button class="link" onclick={() => steps.push({ dir: '.', cmd: '' })}>+ agregar paso</button>
    <button class="link" onclick={resuggest}>volver a sugerir</button>
  </div>
  <label><input type="checkbox" bind:checked={wt} /> correr también en cada worktree</label>
  {#if error}<p class="err">{error}</p>{/if}
</div>

<style>
  .steps { display: flex; flex-direction: column; gap: 8px; padding-left: 24px; }
  .step { display: flex; gap: 8px; align-items: center; }
  .dir { width: 120px; }
  .cmd { flex: 1; }
  .actions { display: flex; gap: 16px; }
  label { display: flex; gap: 8px; align-items: center; }
</style>
