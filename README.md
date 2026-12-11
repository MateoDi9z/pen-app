<div align="center">

<img src="src/assets/logo.svg" alt="PENAPP" width="140" />

# PENAPP

**Tus proyectos viven en el pendrive. Trabajás en la Mac. PENAPP los mueve por vos.**

Un click para traer un repo a la Mac (con sus dependencias instaladas), otro para devolverlo
al pendrive y liberar el espacio. Sin perder nunca un archivo.

[![CI](https://github.com/MateoDi9z/pen-app/actions/workflows/ci.yml/badge.svg)](https://github.com/MateoDi9z/pen-app/actions/workflows/ci.yml)
[![Stars](https://img.shields.io/github/stars/MateoDi9z/pen-app?style=flat&logo=github)](https://github.com/MateoDi9z/pen-app/stargazers)
[![Contributors](https://img.shields.io/github/contributors/MateoDi9z/pen-app)](https://github.com/MateoDi9z/pen-app/graphs/contributors)
[![Last commit](https://img.shields.io/github/last-commit/MateoDi9z/pen-app)](https://github.com/MateoDi9z/pen-app/commits/master)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![macOS](https://img.shields.io/badge/macOS-Apple%20Silicon-black?logo=apple)
![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-2024-orange?logo=rust)
![Svelte](https://img.shields.io/badge/Svelte-5-FF3E00?logo=svelte&logoColor=white)

</div>

---

## ¿Por qué?

Tenés la Mac con poco disco y un pendrive con todos tus proyectos. Trabajar directo sobre el
pendrive es lento (`node_modules` por USB, nunca más), y copiar a mano es una lotería: ¿cuál es la
versión buena?, ¿me olvidé el `.env`?, ¿borré algo que no había devuelto?

PENAPP resuelve eso con un modelo de **préstamo**: el repo vive en el pendrive y se lo presta a la
Mac mientras trabajás.

## Qué hace

- ⬅️ **Traer**: copia el repo a la Mac (todo: `.env`, archivos sin commitear, lo ignorado por
  git) salvo las carpetas regenerables (`node_modules`, `target`, `.next`, …), lo verifica y
  después borra esas carpetas pesadas del pendrive.
- ⚙️ **Preparar solo**: instala con el lockfile congelado (`npm ci`, `bun install`, `pnpm`,
  `cargo build`, …) en segundo plano, con un loader por pasos y log en vivo.
- ➡️ **Devolver**: copia **solo lo que cambió**, verifica la copia y recién ahí libera la Mac.
  Si algo cambió también en el pendrive, es un conflicto y te pregunta: nunca pisa en silencio.
- 🌿 **Worktrees de git**: viajan y se re-enlazan solos.
- 📏 **Cuánto pesa**: cada proyecto muestra lo que ocupa de cada lado.
- ⏏️ **Expulsar** el pendrive desde la app, y si algo lo está usando, te muestra qué procesos son y
  los puede cerrar (con tu confirmación).
- 🖥️ Abrir cualquier repo en **Finder** o en una pestaña de **Warp** con un click.
- ⬆️ **Se actualiza sola**: al abrir te avisa si hay una versión nueva y la instala con un botón.
- 👋 **Primera vez guiada**: te pide la carpeta de la Mac y la del disco externo, una sola vez.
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
5. **Cero consumo en reposo**: detecta el pendrive con FSEvents, sin polling.
6. **Ir y volver no deja nada**: ni cachés ni logs de la app (medido con 6 idas y vueltas).

## Soporte

| Plataforma | Estado |
|---|:---:|
| macOS · Apple Silicon (M1 en adelante) | ✅ |
| macOS · Intel | ❌ |
| Windows | ❌ |
| Linux | ❌ |

Por ahora PENAPP es solo para Mac con Apple Silicon. Si querés traerla a otra plataforma, ¡abrí
un issue!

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
- [ ] Más plataformas (Intel, Linux, Windows)

## Stack

| | |
|---|---|
| App | [Tauri 2](https://tauri.app) |
| Motor | Rust (edition 2024), sin dependencias de Tauri |
| UI | Svelte 5 + TypeScript + Vite |
| Tareas | [just](https://github.com/casey/just) · [bun](https://bun.sh) |

## Instalar

### CLI y agentes

Después de instalar `PENAPP.app` en `/Applications`, podés invocar el CLI sin
abrir la interfaz con `/Applications/PENAPP.app/Contents/MacOS/penapp --pen --help`.
Para tener `pen` en el PATH, tocá **Instalar comando pen** en Ajustes: crea
`~/.local/bin/pen` apuntando a la app, sin pisar otro `pen` que ya exista. A mano es
lo mismo:

```sh
command -v pen  # si ya existe, no lo reemplaces
mkdir -p "$HOME/.local/bin"
ln -s /Applications/PENAPP.app/Contents/MacOS/penapp "$HOME/.local/bin/pen"
```

Agregá `~/.local/bin` al PATH si hace falta. El enlace apunta a la app, por lo
que sigue funcionando al actualizarla en la misma ubicación. Usá `pen list
[filtro]`, `pen status`, `pen init`, `pen bring <id>`, `pen return <id>` y
`pen --help`. Usá el ID completo que muestra `pen list`. Los conflictos se
resuelven en la app. Las consultas leen el estado guardado, que puede no reflejar
cambios externos hasta que la app lo actualice.

Para instalar la skill en OpenCode, copiá `skills/pen/SKILL.md` de este repo a
`~/.config/opencode/skills/pen/SKILL.md` (o a `.opencode/skills/pen/SKILL.md`
en un proyecto). `pen init` agrega reglas al `AGENTS.md` del checkout sin
necesitar la skill.

```sh
curl -fsSL https://github.com/MateoDi9z/pen-app/releases/latest/download/install.sh | sh
```

Baja la última versión ya compilada y la deja en `/Applications` (Mac con Apple Silicon). Cada
versión está en [Releases](https://github.com/MateoDi9z/pen-app/releases), con sus cambios.

## Empezar (desarrollo)

Necesitás macOS (Apple Silicon), [Rust](https://rustup.rs), [bun](https://bun.sh) y
[just](https://github.com/casey/just).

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
just build    # app empaquetada (.app / .dmg)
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
