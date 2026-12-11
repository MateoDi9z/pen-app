<div align="center">

<img src="src/assets/logo.svg" alt="PENAPP" width="140" />

# PENAPP

**Tus proyectos viven en el pendrive. Trabajás en tu equipo. PENAPP los mueve por vos.**

Un click para traer un repo al equipo (con sus dependencias instaladas), otro para devolverlo
al pendrive y liberar el espacio. Sin perder nunca un archivo.

[![CI](https://github.com/MateoDi9z/pen-app/actions/workflows/ci.yml/badge.svg)](https://github.com/MateoDi9z/pen-app/actions/workflows/ci.yml)
[![Stars](https://img.shields.io/github/stars/MateoDi9z/pen-app?style=flat&logo=github)](https://github.com/MateoDi9z/pen-app/stargazers)
[![Contributors](https://img.shields.io/github/contributors/MateoDi9z/pen-app)](https://github.com/MateoDi9z/pen-app/graphs/contributors)
[![Last commit](https://img.shields.io/github/last-commit/MateoDi9z/pen-app)](https://github.com/MateoDi9z/pen-app/commits/master)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Plataformas](https://img.shields.io/badge/escritorio-macOS%20%7C%20Windows%20%7C%20Linux-blue)
![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-2024-orange?logo=rust)
![Svelte](https://img.shields.io/badge/Svelte-5-FF3E00?logo=svelte&logoColor=white)

</div>

---

## ¿Por qué?

Tenés poco disco en el equipo y un pendrive con todos tus proyectos. Trabajar directo sobre el
pendrive es lento (`node_modules` por USB, nunca más), y copiar a mano es una lotería: ¿cuál es la
versión buena?, ¿me olvidé el `.env`?, ¿borré algo que no había devuelto?

PENAPP resuelve eso con un modelo de **préstamo**: el repo vive en el pendrive y se lo presta al
equipo mientras trabajás.

## Qué hace

- ⬅️ **Traer**: copia el repo al equipo (todo: `.env`, archivos sin commitear, lo ignorado por
  git) salvo las carpetas regenerables (`node_modules`, `target`, `.next`, …), lo verifica y
  después borra esas carpetas pesadas del pendrive.
- ⚙️ **Preparar solo**: instala con el lockfile congelado (`npm ci`, `bun install`, `pnpm`,
  `cargo build`, …) en segundo plano, con un loader por pasos y log en vivo.
- ➡️ **Devolver**: copia **solo lo que cambió**, verifica la copia y recién ahí libera el espacio local.
  Si algo cambió también en el pendrive, es un conflicto y te pregunta: nunca pisa en silencio.
- 🌿 **Worktrees de git**: viajan y se re-enlazan solos.
- 📏 **Cuánto pesa**: cada proyecto muestra lo que ocupa de cada lado.
- ⏏️ **Expulsar** el pendrive desde la app, y si algo lo está usando, te muestra qué procesos son y
  los puede cerrar (con tu confirmación).
- 🖥️ Abrir cualquier repo en el explorador de archivos o en una terminal con un click.
- ⬆️ **Se actualiza sola**: al abrir te avisa si hay una versión nueva y la instala con un botón.
- 👋 **Primera vez guiada**: te pide la carpeta local y la del disco externo, una sola vez.
- 📁 **Migrar biblioteca** en Ajustes: mueve la carpeta anterior completa a `penapp/workdir` en el
  mismo volumen y prepara `penapp/vault`. Cerrá los procesos externos y devolvé los repos antes.
- 🗄️ **Vault**: archivá en un ZIP del pendrive un proyecto entero (Editar proyecto) o un solo repo
  (ícono de caja en la columna del pendrive) y restauralo desde *Vault* cuando lo necesites.

## Garantías

Estas reglas no se negocian (están en [`AGENTS.md`](AGENTS.md) y cubiertas por tests):

1. **Nunca perder datos.** El origen no se borra hasta verificar el destino.
2. **Todo borrado pasa por guardas**: la ruta tiene que ser exactamente la del repo, dentro de su
   raíz y sin `..`.
3. **Escrituras atómicas** (temporal + rename) en todo lo que se escribe en el pendrive.
4. **El pendrive se puede desenchufar en cualquier momento**: error claro, nunca un `panic`.
5. **Sin sondeos en reposo**: la detección del pendrive espera notificaciones del sistema.
6. **Ir y volver no deja nada**: ni cachés ni logs de la app (medido con 6 idas y vueltas).

## Soporte

| Sistema | Arquitecturas previstas | Paquete en Releases |
|---|---|---|
| macOS | Apple Silicon (`aarch64`), Intel (`x86_64`) | `PENAPP-<arquitectura>.app.tar.gz` |
| Windows | ARM64 (`aarch64`), Intel/AMD (`x86_64`) | `PENAPP-<arquitectura>-setup.exe` |
| Linux de escritorio | ARM64 (`aarch64`), Intel/AMD (`x86_64`) | `PENAPP-<arquitectura>.AppImage` |

La [guía de plataformas](docs/PLATAFORMAS.md) distingue los targets de build, las verificaciones
realizadas y las pruebas físicas pendientes. Las versiones publicadas antes del port solo incluyen macOS ARM64.

## Roadmap

- [x] Traer y devolver repos con verificación y sin perder datos
- [x] Preparar solo (instalar dependencias con el lockfile congelado)
- [x] Worktrees de git, conflictos a 3 vías, expulsar el pendrive
- [ ] 🔐 **Secrets y variables de entorno**: manejar los `.env` y secretos de cada proyecto de
  forma segura en vez de copiarlos como un archivo más
- [ ] 🗜️ **Compresión** de los proyectos que quedan mucho tiempo en el pendrive, para que ocupen
  menos
- [ ] 🔒 **Encriptación** de esos proyectos guardados, para que un pendrive perdido no exponga tu
  código
- [ ] Validar la matriz multiplataforma con pendrives físicos

## Stack

| | |
|---|---|
| App | [Tauri 2](https://tauri.app) |
| Motor | Rust (edition 2024), sin dependencias de Tauri |
| UI | Svelte 5 + TypeScript + Vite |
| Tareas | [just](https://github.com/casey/just) · [bun](https://bun.sh) |

## Instalar

Elegí el archivo de tu sistema y arquitectura en [Releases](https://github.com/MateoDi9z/pen-app/releases).
En Windows ejecutá el instalador; en macOS extraé la `.app`; en Linux dale permiso de ejecución
a la AppImage y abrila. [Instrucciones por sistema](docs/PLATAFORMAS.md#instalación).

### CLI y agentes

En **Ajustes → Instalar comando pen** la app prepara el comando sin reemplazar otro `pen`.
Si pide agregar una carpeta al `PATH`, hacelo y abrí una terminal nueva. Usá `pen list
[filtro]`, `pen status`, `pen init`, `pen bring <id>`, `pen return <id>` y
`pen --help`. Usá el ID completo que muestra `pen list`. Los conflictos se
resuelven en la app. Las consultas leen el estado guardado, que puede no reflejar
cambios externos hasta que la app lo actualice.

Para instalar la skill en OpenCode, copiá `skills/pen/SKILL.md` de este repo a
`~/.config/opencode/skills/pen/SKILL.md` (o a `.opencode/skills/pen/SKILL.md`
en un proyecto). `pen init` agrega reglas al `AGENTS.md` del checkout sin
necesitar la skill.

## Empezar (desarrollo)

Necesitás [Rust](https://rustup.rs), [bun](https://bun.sh), [just](https://github.com/casey/just)
y las [herramientas nativas de tu sistema](docs/PLATAFORMAS.md#compilar-y-probar).

```sh
git clone https://github.com/MateoDi9z/pen-app.git
cd pen-app
bun install
just dev      # la app en modo desarrollo
```

Otros comandos:

```sh
just test     # tests del motor
just check    # clippy -D warnings + svelte-check
just build    # app empaquetada para el sistema y la arquitectura actuales
just medir <pendrive> <mac> <proyecto> <repo> ["comando"]   # tiempos reales, solo con carpetas de prueba
```

> ⚠️ Para probar a mano usá **carpetas de prueba**, no tus proyectos reales.

## Cómo está armado

```
src-tauri/src/engine/   motor: fotos, traer, devolver (plan a 3 vías), copias atómicas, guardas
src-tauri/src/          config, estado, cola de traslados, preparación, detección del pendrive
src/                    UI en Svelte 5
docs/DESIGN.md          el diseño completo, con el porqué de cada decisión
```

## Contribuir

¡Los PRs son bienvenidos! Leé [`CONTRIBUTING.md`](CONTRIBUTING.md). Todo entra por pull request
y se mergea con la aprobación del mantenedor.

<a href="https://github.com/MateoDi9z/pen-app/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=MateoDi9z/pen-app" alt="Contributors" />
</a>

## Star history

[![Star History Chart](https://api.star-history.com/svg?repos=MateoDi9z/pen-app&type=Date)](https://star-history.com/#MateoDi9z/pen-app&Date)

## Licencia

[MIT](LICENSE) © MateoDi9z
