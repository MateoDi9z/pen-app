# Cómo aportar a PENAPP

¡Gracias por querer sumar! Toda contribución entra por **pull request** y la revisa y aprueba el
mantenedor antes de mergearse. Nadie pushea directo a `master`.

## Flujo

1. Abrí un issue contando qué querés cambiar (bug, idea, mejora). Para cambios chicos podés ir
   directo al PR.
2. Hacé un fork y una rama desde `master` (`feat/…`, `fix/…`).
3. Leé [`AGENTS.md`](AGENTS.md): tiene las reglas que no se negocian (nunca perder datos, guardas
   en todo borrado, escrituras atómicas, cero consumo en reposo).
4. Antes de abrir el PR, que pase todo:

   ```sh
   bun install
   just check   # clippy -D warnings + svelte-check
   just test    # tests del motor
   bun test scripts/paths.test.ts
   ```

5. Abrí el PR contra `master` explicando el qué y el porqué. El CI tiene que quedar en verde.

La [guía multiplataforma](docs/PLATAFORMAS.md) tiene las dependencias por sistema, la prueba
manual con datos descartables y el procedimiento para publicar. La compilación cruzada no
sustituye la ejecución nativa: revisá los resultados de cada variante en Actions.

## Reglas cortas

- **Todo cambio en el motor viene con su test**, con carpetas temporales. Nunca apuntes tests a
  carpetas reales.
- Textos de la UI, errores y docs en **español**.
- Sin dependencias nuevas salvo que haya una razón concreta (la app es liviana a propósito).
- Si una decisión de diseño cambia, actualizá [`docs/DESIGN.md`](docs/DESIGN.md) en el mismo PR.
- Commits chicos y con mensaje claro (`feat: …`, `fix: …`, `docs: …`).

## Reportar un bug

Contá qué hiciste, qué esperabas y qué pasó. Si tiene que ver con la preparación de un repo,
sumá el log ("ver logs" en la app). **Nunca** pegues `.env` ni secretos.
