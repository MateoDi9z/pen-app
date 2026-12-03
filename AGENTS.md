# AGENTS.md

Guía para agentes (y personas) que trabajan en este repo. Leela antes de tocar código.

## Qué es

**PENAPP**: app de escritorio para macOS (Tauri 2 + Rust) que tiene la
biblioteca de proyectos del usuario y mueve sus repos entre el pendrive (donde vive todo) y la Mac
(donde se trabaja). Viaja todo (`.env`, archivos sin commitear o ignorados por git, lo que sea)
salvo las carpetas de dependencias/cachés (`node_modules`, `target`, …). Traer copia, instala con
el lockfile congelado y borra las dependencias del pendrive. Devolver copia solo lo que cambió,
verifica y libera el espacio de la Mac.

El diseño completo está en [`docs/DESIGN.md`](docs/DESIGN.md). Si una decisión cambia, actualizalo
en el mismo cambio.

## Estado

Diseño aprobado (`docs/DESIGN.md`), código sin empezar.

## Stack

- Backend: Rust (edition 2024) + Tauri 2. Frontend: Svelte 5 + TypeScript + Vite (sin SvelteKit).
- Package manager del frontend: **bun**. Tareas: **just** (`just --list`).
- Solo macOS (Apple Silicon).

## Mapa del repo (previsto)

| Ruta | Qué hay |
|---|---|
| `src-tauri/src/engine/` | Motor de copia/sync: recorrer, fotos, traer, devolver, guardas. **Sin dependencias de Tauri.** |
| `src-tauri/src/` (resto) | Comandos de Tauri, config/estado, preparación (install/build), watcher del pendrive, git |
| `src/` | UI en Svelte |
| `docs/DESIGN.md` | Diseño v1 |

## Reglas que no se negocian

1. **Nunca perder datos.** El origen no se borra hasta verificar el destino. Nunca se pisa en
   silencio un cambio del otro lado (eso es un conflicto y se pregunta).
2. **Todo borrado o movimiento pasa por las guardas del motor**: la ruta tiene que ser exactamente
   la del repo, estar estrictamente dentro de su raíz y no tener `..`. Si no, se aborta.
3. **Escrituras atómicas**: temporal + rename, tanto para `config.json`/`state.json` como para cada
   archivo escrito en el pendrive.
4. **El pendrive puede desaparecer en cualquier momento.** Chequear antes de cada operación; un
   error de E/S termina en un error claro, nunca en `panic`. Nada de `unwrap()`/`expect()` en
   código de producción salvo invariantes imposibles de romper.
5. **Cero consumo en reposo**: nada de polling ni timers; detectar el pendrive con FSEvents.
6. **Comandos externos** (`bun`, `pnpm`, `yarn`, `cargo`, …) se corren con el PATH del shell del
   usuario (`$SHELL -ilc`), no con el PATH de la app.
7. **Tests del motor con carpetas temporales.** Nunca apuntar tests ni pruebas automáticas a
   `/Volumes/MateSanDisk/pen-proyects` ni a `~/Projects`: ahí están los proyectos reales. Para
   probar a mano, usar una carpeta de prueba aparte (ej. `/Volumes/MateSanDisk/penapp-pruebas`).
8. **Todo cambio en el motor viene con su test.**
9. **Liviana**: no sumar dependencias (crates o npm) sin una razón concreta.
10. Textos de la UI, errores y docs en **español**.

## Comandos

```sh
bun install   # dependencias del frontend
just dev      # app en desarrollo (bun tauri dev)
just test     # tests del motor (cargo test)
just check    # clippy -D warnings + svelte-check
just build    # app empaquetada (bun tauri build)
```

## Git

- Commits sin atribución a IA (nada de `Co-Authored-By: Claude` ni similares).
- Los commits van firmados con GPG (`commit.gpgsign` está activado).
