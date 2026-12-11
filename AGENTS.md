# AGENTS.md

Guía para agentes (y personas) que trabajan en este repo. Leela antes de tocar código.

## Qué es

**PENAPP**: app de escritorio (Tauri 2 + Rust) que tiene la
biblioteca de proyectos del usuario y mueve sus repos entre el pendrive (donde vive todo) y la Mac
(donde se trabaja). Viaja todo (`.env`, archivos sin commitear o ignorados por git, lo que sea)
salvo las carpetas de dependencias/cachés (`node_modules`, `target`, …). Traer copia, instala con
el lockfile congelado y borra las dependencias del pendrive. Devolver copia solo lo que cambió,
verifica y libera el espacio de la Mac.

El diseño completo está en [`docs/DESIGN.md`](docs/DESIGN.md). Si una decisión cambia, actualizalo
en el mismo cambio.

## Estado

v1 implementada (rama `feat/v1`): motor, cola de transferencias, preparación, detección del
pendrive y UI. Falta la prueba manual con la app abierta (desenchufar a mitad, conflictos reales).

Multiplataforma (rama `feat/soporte-multiplataforma`): código para Windows y Linux implementado;
compila con clippy para ambos y los tests pasan en macOS. Falta correr la suite y la app en
Windows y Linux reales (CI) y probar con un USB físico de pruebas.

## Stack

- Backend: Rust (edition 2024) + Tauri 2. Frontend: Svelte 5 + TypeScript + Vite (sin SvelteKit).
- Package manager del frontend: **bun**. Tareas: **just** (`just --list`).
- Targets: macOS, Windows y Linux en x86-64 y ARM64. Requisitos y validación: [`docs/PLATAFORMAS.md`](docs/PLATAFORMAS.md).

## Mapa del repo

| Ruta | Qué hay |
|---|---|
| `src-tauri/src/engine/` | Motor, **sin dependencias de Tauri**: `walk` (fotos), `bring` (traer), `give_back` (plan a 3 vías + devolver), `copy` (escrituras atómicas), `clean` (borrados con guarda), `git` (worktrees), `paths` (guardas) |
| `src-tauri/src/config.rs`, `state.rs` | `config.json`, `state.json`, fotos en disco, `decide`/`reconcile` |
| `src-tauri/src/library.rs` | Escaneo de repos y sugerencia de pasos por lockfile |
| `src-tauri/src/setup.rs` | PATH del shell, pasos de preparación, cola de preparación |
| `src-tauri/src/worker.rs` | Cola de transferencias (traer/devolver/limpiar), un job a la vez |
| `src-tauri/src/commands.rs`, `drive.rs`, `events.rs`, `lib.rs` | Comandos de Tauri, watcher de `/Volumes`, eventos `"penapp"`, arranque |
| `src-tauri/examples/medir.rs` | Mide traer/limpiar/devolver sobre carpetas de prueba (`just medir …`) |
| `src/` | UI en Svelte 5: `lib/api.ts` (comandos tipados), `lib/store.svelte.ts` (estado y eventos), `lib/components/` |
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
5. **Cero sondeos en reposo**: detectar montajes y desmontajes con eventos del sistema.
6. **Comandos externos** (`bun`, `pnpm`, `yarn`, `cargo`, …): usar el entorno del usuario,
   con shell de login en Unix y el PATH nativo en Windows.
7. **Tests del motor con carpetas temporales.** Nunca apuntar tests ni pruebas automáticas a
   las carpetas que la app tiene configuradas (la de la Mac y la del pendrive): ahí están los
   proyectos reales. Para probar a mano, usar carpetas de prueba aparte (ej.
   `/Volumes/<pendrive>/penapp-pruebas` y `~/penapp-pruebas-mac`).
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
just medir <pendrive> <mac> <proyecto> <repo>   # tiempos reales, SOLO con carpetas de prueba
```

## Versiones

Los paquetes npm `@tauri-apps/*` tienen que coincidir en major.minor con los crates de Rust
(`tauri build` falla si no). Al actualizar uno, actualizar el otro.

## Git

- Commits sin atribución a IA (nada de `Co-Authored-By: Claude` ni similares).
- Los commits van firmados con GPG (`commit.gpgsign` está activado).
<!-- PENAPP:BEGIN -->
## PENAPP

Consultá `pen --help` y `pen list` para encontrar proyectos. Nunca trabajes directamente en el pendrive: trabajá en la copia local. Pedí permiso al usuario antes de devolver un proyecto. Ante errores o conflictos, no borres ni sobrescribas copias; consultá al usuario.
<!-- PENAPP:END -->
