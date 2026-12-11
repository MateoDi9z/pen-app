# PENAPP — diseño v1

> Estado: **aprobado** · 2026-12-03 · v1 implementada (rama `feat/v1`)

## 1. Qué es y por qué

Todo el desarrollo vive en un pendrive. La Mac tiene poco disco (228 GB, ~17 GB libres hoy) y
trabajar directo sobre el USB es lento. PENAPP es una app de escritorio para macOS que tiene la
biblioteca de proyectos (Acme, Nova, …) y, con un click, **trae** repos del pendrive a la Mac
para trabajar y los **devuelve** al pendrive al terminar, liberando el espacio de la Mac.

Un proyecto tiene nombre, logo y varios repos (distintos lenguajes y package managers). Se puede
traer/devolver un repo, varios o todos.

## 2. Objetivos

- Biblioteca de proyectos cargada a mano: nombre, logo, carpeta, repos adentro.
- Traer / devolver uno, varios o todos los repos de un proyecto, con un click.
- **Rápido**: no copiar lo que se regenera (`node_modules`, `target`, …); al devolver, copiar solo
  lo que cambió; copiar en paralelo.
- Al traer, **preparar el repo solo**: instalar dependencias / compilar en segundo plano para
  arrancar a trabajar con todo puesto.
- **Viaja todo** salvo las carpetas de dependencias y cachés regenerables: código, `.git`, `.env`
  con credenciales, archivos sin commitear, archivos que git ignora, lo que sea. Esa es la
  diferencia con pushear y borrar el repo.
- Las dependencias viven solo en la Mac: al traer se borran del pendrive y se generan en la Mac con
  el lockfile congelado. En el pendrive nunca se instalan.
- Soporta git worktrees.
- Si el pendrive no está conectado, avisa; nunca falla ni se cuelga.
- Liviana: casi cero consumo en reposo (la app queda abierta todo el día).
- UI simple con feedback: izquierda lo que está en la Mac, derecha lo que está en el pendrive.
- Rutas raíz de la Mac y del pendrive configurables.

## 3. Fuera de alcance en v1 (para después)

- **Gestor de `.env` / secretos.** En v1 los `.env` viajan como cualquier archivo.
- **Compresión automática** de proyectos que no se usan seguido (Vault es manual; ver §20).
- **Varios pendrives.** El modelo ya guarda una lista de discos y cada proyecto apunta a uno; la UI
  de v1 muestra uno solo.
- Botón "guardar en el pendrive sin devolver" (backup a mitad del día). Sale casi gratis con el
  motor de v1; se agrega después si hace falta.
- Windows / Linux. Operaciones de git (commit, push). Sync entre varias computadoras.

## 4. Lo que nunca puede pasar

- **Perder datos.** El origen nunca se borra hasta verificar la copia en el destino. Nunca se pisa
  en silencio un cambio hecho del otro lado.
- **Pisar una carpeta de la Mac que la app no creó.**
- **Borrar algo fuera de la ruta exacta del repo** (ver guardas en §9).
- Colgarse o romperse si se desconecta el pendrive, incluso a mitad de una copia.
- Consumir CPU en reposo (nada de polling).

## 5. Contexto de referencia (un caso real, con nombres cambiados)

- Mac: Apple Silicon (arm64), APFS, ~17 GB libres. Rust 1.94, tauri-cli 2.11.4, bun 1.4, pnpm 11,
  node 24 (vía nvm), yarn (vía nvm), git 2.54. Zig no está instalado. `rsync` es `openrsync`.
- Pendrive `MiPendrive`: APFS por USB, 123 GB, 84 GB libres. Proyectos en
  `/Volumes/MiPendrive/proyectos/<Proyecto>/…`.
- Acme ocupa 20 GB; Nova 9.6 GB. **La mayoría es regenerable**: `Acme/core/server/target`
  9.7 GB, `Acme/core/.worktrees` 8.5 GB (worktrees con sus propios `target`/`node_modules`),
  varios `node_modules` de 1–2 GB. Sin eso, Acme/core baja a unos cientos de MB.
- Recorrer el pendrive con `node_modules`/`target` adentro tarda minutos (`du` superó 2 min): el
  costo está en la cantidad de archivos, no en los bytes.
- Repos anidados: Nova tiene `web/frontend`, `web/backend`, `services/api`, … (13 repos en total).
- Package managers presentes: bun, cargo, yarn 1.22 (clásico, sin `.yarnrc.yml`), pnpm. Un repo
  (`Nova/services/demo-builder`) tiene `pnpm-lock.yaml` **y** `bun.lock`.
- Los lockfiles no siempre están en la raíz del repo: `Acme/core/server/Cargo.lock`,
  `Acme/core/client/bun.lock`.
- Worktrees en `<repo>/.worktrees/<nombre>`. Git guarda rutas absolutas en los dos sentidos
  (`<worktree>/.git` y `<repo>/.git/worktrees/<n>/gitdir`); las de `Acme/app` ya están rotas
  (apuntan a otra carpeta vieja).
- Ya existe `~/Projects/Acme/infra` en la Mac, además de la copia en el pendrive.

**Medido con la v1** (motor en release, `just medir`, carpetas de prueba en el mismo pendrive):

| Repo | Traer | Limpiar pendrive | Devolver con cambios |
|---|---|---|---|
| `Acme/docs` (404 entradas, 1 MB) | 0,10 s | — | 0,09 s |
| `Nova/web/backend` (2915 entradas, 57 MB sin `node_modules`) | 1,08 s | 17,2 s (en segundo plano) | 0,31 s |

Para comparar: copiar ese backend con `node_modules` (1,3 GB) con `cp -Rp` tardó 77 min.
En reposo (binario release de 10 MB, app abierta sin actividad): 0,0 % de CPU en `top`, ~27 MB de
memoria propia (sin contar el proceso de WebKit).

## 6. Enfoques considerados

**Lenguaje: Rust (elegido) vs Zig.** La velocidad de copia la pone el USB, no el lenguaje: los dos
saturan el disco. Lo que acelera es copiar menos y en paralelo. Tauri es Rust; en Zig no hay nada
maduro equivalente para la ventana. Zig está antes de 1.0 y rompe código entre versiones; Rust
tiene librerías probadas para todo lo que hace falta. Que Zig compile más rápido solo afecta a
compilar esta app, no a los proyectos del usuario.

**Motor de sincronización:**

- **A. Motor propio en Rust con "foto" del préstamo (elegido).** Al traer se guarda la lista de
  archivos con tamaño, fecha y permisos. Al devolver se compara foto, Mac y pendrive: se copia lo
  que cambió en la Mac, se borra lo borrado, y si el pendrive cambió mientras tanto se frena y se
  pregunta. Escritura atómica por archivo, verificación antes de borrar, progreso exacto.
- **B. `rsync` del sistema.** Menos código, pero macOS trae `openrsync` (protocolo 29, menos
  opciones), el progreso hay que parsearlo de texto y no detecta conflictos: pisa sin avisar.
- **C. Git (push/pull a un repo en el pendrive).** Descartado: no lleva `.env`, archivos sin
  commitear ni stashes.

## 7. Modelo

- **Raíces** (configurables): `mac_root` (default `~/Projects`) y, por disco, `drive.root`
  (default `/Volumes/MiPendrive/proyectos`).
- **Disco**: `{ id, nombre, root }`. v1: uno.
- **Proyecto**: `{ id, nombre, logo, drive_id, dir }`. `dir` es relativo y vale igual en los dos
  lados (default = nombre). Ej.: Acme → `~/Projects/Acme` ↔
  `/Volumes/MiPendrive/proyectos/Acme`.
- **Repo**: `{ path }` relativo al proyecto (`core`, `web/frontend`; `.` si el proyecto entero es
  un solo repo) + overrides de preparación (§12). Rutas: `M = mac_root/dir/path`,
  `D = drive.root/dir/path`.
- Un "repo" es normalmente una carpeta con `.git`, pero se permite agregar cualquier carpeta.
- Los archivos sueltos en la carpeta del proyecto que no pertenecen a ningún repo no viajan.
- **Sin superposiciones:** dos proyectos no pueden usar la misma carpeta ni una dentro de la otra, y
  dentro de un proyecto dos repos tampoco (se moverían dos veces). La comparación no distingue
  mayúsculas (APFS y exFAT tampoco: `nova` es la misma carpeta que `Nova`). `.penapp` no puede ser
  la carpeta de un proyecto. Las raíces `mac_root` y `drive.root` no pueden ser la misma ni estar una dentro de
  la otra.

**Agregar proyecto:** nombre, logo (imagen que se copia a los datos de la app; si no hay, iniciales
con color) y carpeta. La app escanea la carpeta en los dos lados (profundidad ≤ 4, sin entrar a
carpetas excluidas ni dentro de un repo ya encontrado) y propone los repos encontrados; el usuario
marca cuáles. Botón "volver a escanear" para sumar repos nuevos de cualquiera de los dos lados.
También se puede pegar la URL de un repo y elegir dónde clonarlo (pendrive o Mac): corre
`git clone` con el PATH del shell dentro de la carpeta del proyecto (sin pedir contraseña: si hace
falta, falla con el error de git) y vuelve a escanear. Clonado en la Mac no corre la preparación.

## 8. Estados de un repo

| Estado | Significa |
|---|---|
| `EnPendrive` | Existe solo en el pendrive. Se puede traer. |
| `EnMac` | Prestado: el pendrive conserva su copia; la Mac tiene la de trabajo y hay una foto. |
| `EnAmbos` | Existe en los dos lados y la app no lo prestó (estado inicial o post-crash). El usuario elige. |
| `Faltante` | La app esperaba encontrarlo en un lado y no está. Se muestra y se resuelve. |

Más estados transitorios de UI: en cola, copiando, verificando, preparando, falló, conflicto.

**Resolución de `EnAmbos`:**
- *Quedarme con la de la Mac* → pasa a `EnMac` con foto = estado actual del pendrive. Al devolver,
  el pendrive queda espejo de la Mac copiando solo las diferencias.
- *Quedarme con la del pendrive* → la carpeta de la Mac va a la **Papelera** de macOS; pasa a
  `EnPendrive`. Se niega si esa carpeta es, contiene o está dentro de la copia de un repo prestado
  (`EnMac`).

Un repo que existe solo en la Mac (creado ahí) es `EnMac` con foto vacía: devolverlo copia todo.

**Reconciliación al arrancar la app** (cubre cualquier corte a mitad de operación):
- estado `EnPendrive` pero existe `M` → `EnAmbos`.
- estado `EnMac` pero no existe `M` y sí `D` → `EnPendrive` (con aviso), salvo
  si hay residuos de recuperación: se conserva el estado y la foto para revisión.
- repos que ya no están en la config se olvidan (estado y foto), **salvo los `EnMac`**: una config
  apartada por dañada no puede borrar la foto de un repo prestado.
- Con el lock y todos los discos conectados se limpian `incoming/` y
  `trash/verified/`; nunca se purgan automáticamente `rescate/` ni la papelera antigua.

## 9. Traer (pendrive → Mac)

1. **Chequeos:** pendrive conectado; `M` no existe (si existe → `EnAmbos`); espacio (§15).
2. **Recorrer `D`** con exclusiones (§11). El resultado es la **foto** `S`: por entrada, ruta
   relativa, tipo (archivo / carpeta / symlink), tamaño, mtime en ns, permisos, destino del symlink.
3. **Copiar** a `mac_root/.penapp/incoming/<uuid>` (mismo volumen que `M`), en paralelo.
   Symlinks se copian como symlinks (nunca se siguen). Se preservan permisos y mtime exacto (mtime
   se setea explícitamente; es la base de la detección de cambios).
4. **Verificar**: recorrer la copia y comparar contra `S`. Si un archivo cambió durante la copia
   (alguien lo estaba escribiendo), reintentarlo una vez; si sigue, fallar con mensaje claro.
5. **Renombrar** `incoming/<uuid>` → `M` (atómico: `M` aparece solo cuando está completo).
6. **Worktrees**: reparar enlaces (§13) antes de dar el repo por listo.
7. Guardar `S` y marcar `EnMac`.
8. Encolar la **preparación** (§12). El repo ya se puede abrir; la preparación corre aparte.
9. **Limpiar el pendrive:** con el repo ya listo en la Mac, se borran del pendrive sus carpetas
   regenerables (§11), en segundo plano y con la prioridad más baja (borrar cientos de miles de
   archivos en USB tarda minutos). Si se corta (pendrive desconectado, "devolver" de ese repo), se
   retoma la próxima vez que se traiga. No afecta la foto ni los conflictos: esas carpetas nunca se
   comparan.

Cancelar antes del paso 5: se borra `incoming/<uuid>`; el pendrive no se tocó.

## 10. Devolver (Mac → pendrive)

Notación: `S` = foto, `M` = estado actual de la Mac, `D` = estado actual del pendrive (los dos
recorridos con las mismas exclusiones). Dos entradas son iguales si coinciden tipo y, según el tipo:
archivo → tamaño + mtime + permisos; symlink → destino; carpeta → existe.

1. **Chequeos:** pendrive conectado; si hay una preparación corriendo para ese repo, se cancela
   (previa confirmación).
2. Recorrer `M` y `D`. Si git falló en una carpeta de la lista (§11) que **viajó al traer** (está
   en la foto: git versionaba algo adentro), se aborta sin tocar nada: sin git no se sabe qué
   comparar ahí. Lo mismo en la verificación (paso 7), antes de liberar la Mac.
3. **Clasificar** cada ruta de `S ∪ M ∪ D`:
   - `M[p] == D[p]` → nada que hacer.
   - `D[p] == S[p]` → cambio hecho en la Mac → aplicar `M[p]` sobre el pendrive (crear, actualizar
     o borrar).
   - si no → **conflicto**: el pendrive cambió desde que se trajo y no coincide con la Mac.

   La regla `M == D → nada` hace que un "devolver" interrumpido se pueda reintentar y siga donde
   quedó, sin conflictos falsos.
4. **Conflictos:** si hay alguno, no se aplica nada. Se muestra la lista (ruta y qué pasó en cada
   lado) con dos opciones:
   - *Usar la versión de la Mac*: antes de pisar, se copian las versiones del pendrive de esos
     archivos a `drive.root/.penapp/conflictos/<proyecto>/<repo>/<fecha>/` y después se aplica.
   - *Cancelar*: no cambia nada; el repo sigue en la Mac.
5. **Aplicar** sobre el pendrive: primero los borrados, más profundos primero (incluye las rutas
   que cambian de tipo, archivo ↔ carpeta; así también un cambio solo de mayúsculas es seguro en
   APFS sin distinción de mayúsculas) → carpetas nuevas → archivos (cada uno se escribe en
   `.<nombre>.penapp-tmp` en la misma carpeta y se renombra encima) → symlinks.
6. **Durabilidad:** `fsync` por archivo escrito y un `F_FULLFSYNC` al final (sin esto el pendrive
   puede tener datos en su caché aunque la escritura "terminó").
7. **Verificar:** recorrer `D` de nuevo, después `M`, y exigir `D == M` en todo. Si no, error: no
   se borra nada de la Mac y el repo sigue `EnMac`.
8. **Liberar la Mac:** renombrar `M` → `mac_root/.penapp/rescate/<uuid>` (instantáneo: desde ahí
   nadie puede escribir por la ruta de `M`) y **recién ahí confirmar** que la copia movida sigue
   igual al recorrido de `M` del paso 7, sin git (los `.git` de los worktrees todavía apuntan a la
   ruta vieja): cada entrada con tipo/tamaño/mtime/permisos y cada carpeta leída para encontrar
   entradas nuevas (se ignora lo mismo que ignora el recorrido). Así no se pierde una edición
   hecha durante la verificación.
   - Si algo cambió: la copia vuelve a `M` y el devolver falla (reintentar lleva el cambio). Si
     algo recreó `M` mientras tanto, eso se aparta a `mac_root/.penapp/rescate/<uuid>` (nunca se
     borra solo) y vuelve la copia completa: devolver después una copia parcial borraría del
     pendrive todo lo que le falta. Si la copia no puede volver a `M`, va a `rescate/` (nunca se
     queda en la papelera, que se vacía sola).
    - Si coincide: mover esa carpeta a `trash/verified/<uuid>`, marcar `EnPendrive`, borrar la foto y vaciar solo `trash/verified` **dentro del mismo job**
     (fase "borrando de la Mac"; así ningún otro devolver la usa mientras se vacía). Al terminar
     avisa "✓ … volvió al pendrive y se borró de la Mac", o qué quedó sin borrar (se reintenta en
      el próximo devolver). Los residuos antiguos de `trash/` no se borran automáticamente.
9. **Worktrees:** reescribir los enlaces en `D` (§13).

Si se desconecta el pendrive a mitad: se aborta, el repo sigue `EnMac` y la copia de la Mac está
intacta. El pendrive puede quedar con parte de los archivos ya actualizados (cada uno completo,
nunca a medias); reintentar termina el trabajo.

**Guardas de borrado** (con tests): solo se borra/mueve una ruta si (a) es exactamente la `M` o `D`
calculada del repo, o (b) es un archivo/carpeta dentro de esa ruta que el motor decidió tocar
(cambios de §10, carpetas regenerables de §9 paso 9). Además tiene que estar estrictamente dentro
de la raíz correspondiente (nunca igual a la raíz) y no contener `..`. Cualquier otra cosa es un
bug y aborta.

Limitación aceptada: un cambio que deja el archivo con el mismo tamaño, la misma mtime y los mismos
permisos no se detecta (en la práctica no pasa: editar cambia la mtime). No se comparan hashes.

## 11. Exclusiones

**Regla general: viaja todo**, esté o no trackeado por git (`.env`, archivos sin commitear,
archivos ignorados, un `dist/` sin versionar, lo que sea). Solo se excluye lo de esta lista:

- **Carpetas regenerables** (lista editable en ajustes), en cualquier nivel. Por defecto, solo
  dependencias y cachés que se regeneran solas: `node_modules`, `target`, `.venv`, `venv`,
  `__pycache__`, `.pytest_cache`, `.mypy_cache`, `.next`, `.nuxt`, `.svelte-kit`, `.turbo`,
  `.parcel-cache`, `.vite`. Salidas de build como `dist/`, `build/` o `coverage/` **viajan**.
- **Regla de seguridad:** una carpeta de la lista se saltea **solo si git no trackea nada adentro**
  (`git ls-files` del repo o worktree que la contiene). Así nunca falta en la Mac algo versionado
  y `git status` no muestra borrados fantasma. En carpetas sin git, la lista se aplica tal cual.
- **Archivos que nunca viajan:** `.DS_Store` (Finder lo reescribe solo y generaría conflictos
  falsos) y los temporales `*.penapp-tmp`.
- Las carpetas excluidas no se copian ni se comparan. **Al traer, se borran del pendrive** (§9
  paso 9) y la preparación las genera en la Mac (§12). Al devolver, se van con la copia de la Mac.
  En el pendrive nunca se instalan dependencias.
- Si `git ls-files` falla para el repo o worktree que contiene una carpeta de la lista (ej. un
  worktree con el enlace roto), la carpeta se excluye igual pero **no se borra** del pendrive y
  traer avisa cuáles quedaron sin copiar.
- **La lista se valida:** solo nombres sueltos (sin `/`, ni `.` ni `..`); `.git` no se puede
  excluir en ninguna de las dos listas y `.penapp` no se puede excluir como carpeta. En Ajustes, las etiquetas dicen qué pasa ("al traer se borran del pendrive",
  "se pierden al devolver") y un nombre fuera de la lista de fábrica pide confirmación.

## 12. Preparar (instalar / compilar)

- **Los pasos los define el usuario, por repo.** Cada repo tiene una lista ordenada de pasos
  `{ carpeta relativa, comando }` (ej. Acme/core: `client` → `bun install --frozen-lockfile`,
  `server` → `cargo build --locked`). Ahí entra cualquier cosa que haga falta además de instalar
  (`just setup`, generar código, etc.). Un repo sin pasos no se prepara.
- **La app sugiere, el usuario confirma.** Al agregar un repo, la app busca lockfiles (hasta
  profundidad 3, sin entrar a excluidas ni a worktrees) y precarga los pasos con la tabla de abajo.
  El usuario los revisa, edita, borra o agrega antes de guardar. **Nunca se corre un comando que el
  usuario no vio.** Botón "volver a sugerir" en la edición del repo.

  ```
  Acme › core · pasos al traer (en orden, en la Mac)
    carpeta   comando
    client    bun install --frozen-lockfile        ✕
    server    cargo build --locked                 ✕
    + agregar paso
  ☑ correr también en cada worktree
  ```

- **Worktrees:** si el repo tiene la opción marcada (por defecto sí), los mismos pasos corren en cada
  worktree, con las mismas carpetas relativas (si la carpeta no existe en ese worktree, se saltea).

  Sugerencias por lockfile:

  | Lockfile | Comando |
  |---|---|
  | `pnpm-lock.yaml` | `pnpm install --frozen-lockfile` |
  | `bun.lock` / `bun.lockb` | `bun install --frozen-lockfile` |
  | `yarn.lock` | `yarn install --frozen-lockfile` (yarn 1) · `yarn install --immutable` (si hay `.yarnrc.yml`, yarn ≥ 2) |
  | `package-lock.json` | `npm ci` |
  | `Cargo.lock` | `cargo build --locked` |
  | `uv.lock` | `uv sync --locked` |
  | `poetry.lock` | `poetry install` |
  | `go.sum` | `go mod download` |

  Las sugerencias usan siempre el lockfile congelado: nunca se modifica el lockfile. Si no coincide
  con el manifiesto (`package.json`, `Cargo.toml`, …), el paso falla y el error lo dice así ("el
  lockfile no coincide con package.json: actualizalo a mano").

  Si una carpeta tiene varios lockfiles JS, la sugerencia usa el campo `packageManager` de
  `package.json`; si no hay, el lockfile modificado más recientemente.
- **PATH:** una app de macOS abierta desde el Dock no hereda el PATH del shell (nvm, bun, cargo
  viven ahí). Al iniciar, obtener el PATH con `$SHELL -ilc 'printf %s "$PATH"'` y usarlo para
  todos los comandos.
- **Cola global, un paso a la vez** (evita que tres `cargo build` maten la Mac). Orden: el de
  llegada; dentro de un repo, sus pasos en orden, primero en el checkout principal y después en los
  worktrees. Si un paso falla, se frenan los siguientes de ese repo.
- Salida en vivo en la UI (últimas líneas) y completa en un archivo de log. Estado por repo:
  `preparando 1/3`, `listo`, `falló (ver log)` con botón reintentar. Que falle la preparación no
  cambia dónde está el repo.
- Si falta la herramienta (ej. `yarn` no está), el error lo dice con esas palabras.

## 13. Worktrees

- Los worktrees que están dentro del repo (ej. `.worktrees/ui-v3`) viajan con él; sus carpetas
  regenerables se excluyen igual.
- Después de cada movida, en el destino, PENAPP reescribe los dos archivos del enlace de cada
  worktree que está dentro del repo: `<worktree>/.git` (`gitdir: <repo>/.git/worktrees/<id>`) y
  `<repo>/.git/worktrees/<id>/gitdir` (`<worktree>/.git`), con escritura atómica y las guardas del
  motor. **No se usa `git worktree repair`**: corrido en una copia, también reescribe el `.git` de
  los worktrees registrados fuera del repo para que apunten a la copia. Los enlaces relativos se
  dejan como están; si `.git/worktrees/<id>` no existe o es de otro worktree, ese no se toca y se
  avisa.
- Al traer se hace **antes** de dar el repo por listo (hasta ese momento el `.git` del worktree
  copiado apunta al repo del pendrive y git operaría sobre el otro lado); al devolver, después de
  confirmar y liberar la Mac. Si falla, la movida no se deshace (ya está verificada): queda un aviso
  que nombra esos worktrees y sugiere devolver y volver a traer (al revés si quedó en el pendrive).
  Nunca se sugiere `git worktree repair`: en una copia re-enlaza también los worktrees de afuera.
- No se cambia la config de git del usuario (nada de `worktree.useRelativePaths`).
- Worktrees que viven fuera del repo no se gestionan (se avisa si `git worktree list` los muestra).
- Cada repo muestra cuántos worktrees tiene registrados (`.git/worktrees`, sin correr git) en el
  lado donde está. Desde ahí se listan (`git worktree list`) y se borran con
  `git worktree remove --force`, previa confirmación. Si la carpeta ya no existe se borra solo el
  registro; si existe, tiene que estar dentro de la raíz de ese lado (guarda del motor).
- Al migrar la biblioteca, un worktree borrado a mano (registro sin carpeta) se ignora, y una
  carpeta cuyo registro se borró se mueve como una carpeta más: no frenan la migración.

## 14. Detección del pendrive

- Conectado = existe la carpeta `drive.root`.
- Vigilar `/Volumes` con FSEvents (crate `notify`, no recursivo): al montar/desmontar, re-chequear y
  avisar a la UI. Cero polling.
- Volver a chequear justo antes de cada operación.
- Si el volumen está montado pero falta la carpeta: "No encuentro `proyectos` en MiPendrive"
  con acceso directo a ajustes.
- Sin pendrive: la columna derecha se ve deshabilitada con el aviso; lo que está en la Mac sigue
  visible y usable; los botones de mover quedan deshabilitados con el motivo.
- Desconexión a mitad de copia: los errores de E/S abortan rápido con mensaje claro (§10).
- Botón **Expulsar** en la barra de arriba: `diskutil eject /Volumes/<disco>` (como Finder). Se
  niega si la cola tiene traslados o limpiezas; si algo usa el disco, muestra el error de diskutil.
- Si expulsar falla aparece **Forzar…**: lista con `lsof +f` los procesos del usuario que tienen algo
  abierto en el disco (nombre, PID y carpeta), pide confirmación, manda SIGTERM (SIGKILL a los 3 s a
  los que sigan) y vuelve a expulsar. Solo cierra pids que siguen usando el disco al confirmar; los
  del sistema (Spotlight) no se ven ni se tocan.

## 15. Espacio libre

- Mostrar espacio libre en el encabezado de cada columna (se actualiza tras cada operación y en cada
  evento de disco, sin polling).
- **Traer:** bytes a copiar (de la foto) + 1 GB de margen ≤ libre en la Mac; si no, se bloquea con
  los números a la vista. Si después de copiar quedarían menos de 5 GB, avisar que la instalación de
  dependencias podría no entrar.
- **Devolver:** bytes a escribir ≤ libre en el pendrive + margen.

## 16. UI

```
┌───────────────────────────────────────────────────────────────────────────┐
│ PENAPP                         ● MiPendrive conectado    + Proyecto    ⚙ │
├──────────────────────────────────┬────────────────────────────────────────┤
│ EN ESTA MAC · 17 GB libres       │ MIPENDRIVE · 84 GB libres             │
│                                  │                                        │
│ ┌─[L]─ Acme ──────────────┐   │ ┌─[R]─ Nova ──────────────── 9 repos ┐ │
│ │ ☑ core      ● listo        │   │ │ ☐ web/frontend                     │ │
│ │ ☑ app       ◐ bun install… │   │ │ ☐ web/backend                      │ │
│ │ ☐ Todos     [ Devolver → ] │   │ │ ☐ services/api           …         │ │
│ └────────────────────────────┘   │ │ ☐ Todos        [ ← Traer ]         │ │
│                                  │ └────────────────────────────────────┘ │
│                                  │ ┌─[L]─ Acme ───────────── 2 repos ┐ │
│                                  │ │ ☐ docs   ☐ infra   [ ← Traer ]     │ │
│                                  │ └────────────────────────────────────┘ │
├──────────────────────────────────┴────────────────────────────────────────┤
│ Copiando Acme/core → Mac  ███████░░░  142 MB / 210 MB · 85 MB/s · 1s  ✕ │
│ En cola: Acme/app                                          ver logs ▾  │
└───────────────────────────────────────────────────────────────────────────┘
```

- **Izquierda: en esta Mac. Derecha: en el pendrive.** Cada proyecto es una tarjeta con logo,
  nombre y sus repos de ese lado. Un proyecto con repos repartidos aparece en las dos columnas, cada
  tarjeta con los suyos.
- **Ordenar** abre una lista de proyectos activos para reordenar por arrastre o teclado.
  «Listo» guarda una única prioridad en la configuración. Ambas columnas la respetan al mover repos
  o desconectar discos; cancelar no cambia nada.
- Si hay varios discos configurados, la columna derecha permite elegir uno. La izquierda muestra
  todos los proyectos locales con el nombre de su disco. Cada traslado usa el disco del proyecto.
  Las acciones que aún dependen del disco principal solo se ofrecen para ese disco ([#14](https://github.com/MateoDi9z/pen-app/issues/14)).
- **Teclado:** `?` muestra los atajos. `⌘1` / `⌘2` enfocan las columnas; `J` / `K` recorren
  sus tarjetas. `⌘⇧O` abre el orden, `⌘N` crea un proyecto y `⌘,` abre Ajustes. Tab recorre
  los controles y Esc cierra el diálogo salvo la bienvenida obligatoria.
- Cada repo: checkbox, rama del checkout de ese lado y estado. Si no se puede leer, se muestra
  la última rama conocida, identificada como tal; si nunca se pudo leer, no se inventa una.
  Las ramas se actualizan con los eventos y al enfocar la ventana, sin consultas periódicas.
  "Todos" marca todos. El botón de la tarjeta mueve los marcados (o
  todos si no hay ninguno marcado) al otro lado e indica cuántos se van a mover.
- **Barra de actividad** abajo: operación actual con progreso (archivos, bytes, MB/s, tiempo
  restante, cancelar), cola, y panel de logs desplegable con la salida de la preparación.
- Conflictos y `EnAmbos` se resuelven en un diálogo con la lista de archivos y las opciones de §8/§10.
- Editar proyecto: nombre, logo, carpeta, repos (re-escanear) y los pasos de preparación de cada
  repo (§12).
- Ajustes: `mac_root`, disco (nombre, ruta), lista de exclusiones.
- Tema claro/oscuro según macOS. Textos en español.
- Notificación del sistema al terminar una operación si la ventana no tiene foco.

### Primera vez y actualizaciones

- Sin `config.json` (primera vez), la app abre Ajustes como bienvenida y no deja cerrarla sin
  guardar: la carpeta de la Mac y la del disco externo (el nombre del disco sale del volumen).
- Al abrir, una sola consulta a GitHub por el último release (desde Rust con `curl`: la versión
  sale de la redirección de `/releases/latest`, sin el límite de la API). En Ajustes, **Buscar
  actualizaciones** hace la misma consulta a pedido y dice si ya está la última o por qué falló.
  Si hay una más nueva aparece **Actualizar a vX.Y.Z** (en el encabezado y en Ajustes): baja `PENAPP-aarch64.app.tar.gz` al lado de la app instalada, la
  reemplaza con dos renames (si falla, vuelve la anterior) y abre la nueva. Se niega con traslados
  o preparaciones en curso, y en desarrollo.

## 17. Errores y feedback

- Todo error se muestra en español, diciendo qué pasó, si se perdió algo (casi siempre "no se tocó
  nada") y qué hacer. Nunca un stack trace.
- Una operación a la vez sobre el disco (cola global de transferencias). Dentro de una, los archivos
  se copian en paralelo.
- Eventos de progreso hacia la UI limitados (~10 por segundo).

## 18. Consumo en reposo

- En reposo el backend no hace nada salvo el watcher de `/Volumes` (FSEvents, costo ~0).
- La UI no tiene timers ni animaciones cuando no hay actividad.
- El costo fijo es el WebView de Tauri (decenas de MB de RAM); la CPU en reposo debe ser ~0 %.

## 19. Stack

- **Tauri 2 + Rust** (edition 2024). Frontend **Svelte 5 + TypeScript + Vite** (sin SvelteKit),
  **bun** como package manager.
- El motor (`engine`) es Rust puro, sin dependencias de Tauri, para testearlo con `cargo test`.
  Reporta progreso por callback/canal; los comandos de Tauri lo envuelven y usan `ipc::Channel`.
- Crates previstos: `serde`/`serde_json`, `rayon` (copia paralela), un walker (`walkdir` o `jwalk`
  si recorrer en paralelo rinde más sobre USB: medir), `notify`, `libc` (`statfs`, `fsync`,
  `F_FULLFSYNC`), `thiserror`, `trash`, `tempfile` (tests); plugins `dialog` y `notification`.
- Copia de archivos: `std::fs::copy` (en macOS usa `fcopyfile`) + mtime explícito con
  `File::set_times`.

## 20. Persistencia

En `~/Library/Application Support/<identifier>/`:
- `config.json`: ajustes (apariencia: `auto`/`light`/`dark`, por defecto `auto`), discos, proyectos, repos y overrides de preparación.
- `state.json`: estado de cada repo.
- `snapshots/<proyecto>/<repo>/snapshot.json`: fotos (el repo puede ser una ruta anidada o `.`).
- `logos/`, `logs/<proyecto>/<repo>/setup.log`.
- `migration.json`: intención de migración pendiente, con rutas, identidad y worktrees internos.

En Ajustes se puede migrar explícitamente la raíz anterior completa a `penapp/workdir`, en el mismo
volumen, y se prepara `penapp/vault`. El intent se guarda antes del rename y un marcador identifica
el árbol movido; al arrancar se repara y se adopta solo el destino identificado. Si no se puede
comprobar, se conserva el intent y no se reconcilia ni se purga staging. Se bloquean préstamos,
copias en ambos lados, trabajos y preparaciones. Los worktrees fuera de su repo bloquean la migración.
Cada escritura de reparación de worktrees tras migrar comprueba antes que el volumen siga siendo el
mismo (montaje y dispositivo); si falla, el intent se conserva y el próximo arranque lo reintenta.
La elección del volumen en bienvenida todavía no está implementada.

**Vault** (`penapp/vault/<id>.zip`, manual, un proyecto entero del pendrive o uno de sus repos):
- El id de Vault es el del proyecto (`p`) o la clave del repo (`p/ruta`); en disco (ZIP y staging)
  la `/` pasa a `~` (`p~ruta.zip`; los ids de proyecto son slugs sin `~`). `config.archived` guarda
  los dos tipos de id. Un repo `.` o que contiene otros repos del proyecto no se archiva suelto (se
  archiva el proyecto). Un repo archivado sale de la vista, de `reconcile`, de `pen list` y de
  `pen bring`, pero sigue en la config (`set_repos` lo conserva aunque un escaneo no lo vea) para
  poder restaurarlo. Se archiva con el ícono de caja de cada repo en la columna del pendrive.
- *Archivar* exige: ningún repo **de ese proyecto** prestado ni con copia en la Mac (los de otros
  proyectos no importan; restaurar exige lo mismo),
  ningún worktree fuera del proyecto y ningún proceso con archivos abiertos ahí. Se crea el ZIP
  (temporal + rename sin pisar, verificado en streaming contra el origen), se mueve el proyecto
  entero con `renameatx_np(EXCL)` a un staging propio del mismo volumen (`.penapp-pending`), se
  re-verifica contra el ZIP y recién ahí pasa a `.penapp-verified`. Confirmado eso, se borra ese
  árbol (`purge_verified`: solo hijos de `.penapp-verified`, con las guardas de `remove_tree`, sin
  seguir symlinks); si el borrado falla, solo se avisa con la ruta (el ZIP ya está). Al arrancar con
  el pendrive montado se vacía `.penapp-verified` igual que `trash`; `.penapp-pending` nunca se
  purga. Si algo falla, el proyecto vuelve a su lugar sin pisar nada; si no puede, se avisa dónde quedó.
- Un proyecto archivado se marca en `config.archived` (ids; escritura atómica): sale de la biblioteca
  y de `reconcile`, pero se conservan su config, estado y fotos. Restaurar lo desmarca. Si el corte
  fue entre el ZIP y la config, al arrancar (o al montar) ZIP presente + carpeta ausente lo marca, y
  sin ZIP + carpeta presente lo desmarca. ZIP y carpeta a la vez no se decide solo.
- Operaciones cortadas: `<id>.archivar` / `<id>.restaurar` en `.penapp-pending` aparecen en el diálogo
  Vault con *Reintentar*. Un archivado cortado recalcula los excluidos (seguro: se verifica byte a
  byte contra el ZIP), completa o devuelve el árbol al workdir sin pisar; sin ZIP solo lo devuelve.
  Una restauración reusa el staging solo si es idéntico al ZIP y nunca lo borra: si difiere, avisa
  con la ruta.
- Solo se omiten del ZIP directorios de `excludes` sin archivos versionados (`tracked_under`), sin
  `.git` anidado y fuera de `.git`; nunca archivos sueltos. El mismo conjunto filtra la verificación
  del origen; el staging extraído se verifica sin filtro.
- *Restaurar*: extrae a staging, verifica, publica con rename sin pisar, repara los worktrees
  internos (`repair_worktrees`) y solo entonces retira el ZIP exacto (mismo inodo/mtime). Si falla
  antes de publicar, el ZIP queda intacto. Si quedaron ZIP y destino por un corte, se completa solo
  si el destino coincide byte a byte con el ZIP; si no, se avisa sin borrar.
- La UI: botón *Vault* en la cabecera (lista de ZIPs con *Restaurar*) y *Archivar en Vault* en
  Editar proyecto.
- Archivar, restaurar y reintentar son jobs de la cola de transferencias (`JobKind::Archive`,
  `Restore`, `VaultRetry`, con el id del proyecto y `repo` vacío): se validan al encolar (el error se
  ve en el modal, que se cierra si se encoló), corren de a uno y se ven en la barra de actividad (sin
  cancelar). El ZIP se arma sin el lock del estado: mientras el job está en la cola, los comandos que
  cambian la config de ese proyecto se niegan, y un job de Vault no convive en la cola con jobs de
  lo que mueve (todo el proyecto o ese repo), ni al revés. Así un segundo click no relanza la operación.

**Ir y volver no deja nada.** La foto y el log de un repo existen solo mientras está en la Mac: se
borran juntos cuando deja de estarlo (devolver, "quedarme con la del pendrive", o si su copia
desaparece sin residuos de recuperación). Solo la papelera verificada se vacía al devolver.
Las copias en `rescate/` y la papelera anterior requieren revisión manual. El WebView corre en modo `incognito` (sin caché ni datos de WebKit en
disco). Lo único que crece es el caché global del gestor de paquetes al preparar, y solo cuando
cambia el lockfile (medido: 6 idas y vueltas de un repo con `npm ci` dejaron `~/.npm/_cacache`
idéntico).

Toda escritura es atómica (archivo temporal + rename). Los ajustes (`mac_root`, `drive.root` **y las
exclusiones**) solo se cambian si no hay repos `EnMac` ni traslados en cola: agregar una exclusión
con un repo prestado haría que devolver borre esa carpeta del pendrive. Un `config.json` o
`state.json` dañado nunca se pisa: se aparta como `*.corrupto-<fecha>` y se avisa.

## 21. Pruebas

Del motor, con carpetas temporales (Mac y pendrive simulados), como mínimo:
- traer + devolver ida y vuelta deja el pendrive idéntico (contenido, permisos, mtime, symlinks,
  carpetas vacías);
- exclusiones: se saltean las regenerables no versionadas; viajan `.env`, archivos ignorados por
  git, un `dist/` sin versionar y un `node_modules` con algo versionado adentro; `.DS_Store` se
  ignora;
- limpieza al traer: borra del pendrive solo las carpetas regenerables no versionadas de ese repo,
  y nada más; si se corta a mitad, la siguiente vez termina;
- devolver propaga altas, cambios, borrados y `chmod +x`;
- cambio en el pendrive durante el préstamo → conflicto; "usar la de la Mac" respalda y aplica;
- devolver interrumpido a mitad → el reintento termina sin conflictos falsos;
- guardas de borrado rechazan la raíz, rutas con `..` y rutas fuera de la raíz;
- worktrees: después de traer, `git -C <worktree> status` funciona y apunta a la copia de la Mac;
- reconciliación al arrancar para cada caso de §8;
- sugerencia de pasos de preparación (lockfiles en subcarpetas, varios lockfiles JS);
- los pasos corren en orden, en el checkout y en cada worktree, y un fallo frena los siguientes.

## 22. Decisiones mías (para revisar)

1. Raíces globales + carpeta relativa por proyecto (misma estructura en los dos lados). Sin ruta
   absoluta distinta por proyecto en v1.
2. La lista de regenerables por defecto tiene solo dependencias y cachés; `dist/`, `build/` y
   `coverage/` viajan. Una carpeta de la lista igual viaja si git versiona algo adentro.
   `.DS_Store` nunca viaja.
3. Los pasos de preparación son por repo (no por proyecto), porque cada repo de un proyecto usa
   otro lenguaje. Se sugieren por lockfile, el usuario confirma, corren también en los worktrees,
   de a uno. Para Rust la sugerencia es `cargo build --locked` (debug).
4. La limpieza de dependencias en el pendrive corre en segundo plano después de traer, para no
   demorar ni el traer ni el devolver.
5. Al devolver, la copia de la Mac se borra después de verificar (sin pasar por la Papelera, para
   liberar espacio de verdad).
6. Conflictos: todo o nada ("usar la de la Mac" con respaldo, o cancelar). Sin merge por archivo.
7. Detección de cambios por tamaño + mtime + permisos, sin hashes.
8. Svelte 5 + bun para la UI; notificación del sistema al terminar si la ventana no tiene foco.
9. Una transferencia a la vez.

## 23. A criterio de quien construye

- Cantidad de hilos de copia y si el walker es paralelo (medir contra el pendrive real).
- Formato interno de las fotos (JSON alcanza; cambiar si pesa).
- Estilo visual fino, ícono de la app, textos exactos de errores.
- Estructura interna de módulos más allá de "motor sin Tauri".

## 24. Futuro

- Gestor de `.env` / secretos.
- Vault: archivado comprimido de proyectos fríos en el pendrive (estado `Archivado`).
  Falta: archivado automático por antigüedad y un flujo para ZIP + proyecto presentes sin staging
  (corte entre crear el ZIP y mover el proyecto).
- Varios pendrives (columna derecha por disco o pestañas).
- "Guardar en el pendrive sin devolver".

## CLI (incremento de consultas)

El ejecutable de la app despacha `--pen` o el nombre `pen` antes de iniciar
Tauri. `list` y `status` leen configuración y estado sin reconciliar ni escribir;
el estado mostrado puede quedar desactualizado frente a cambios externos.
`init` agrega un bloque delimitado a `AGENTS.md` en el checkout local mediante
un temporal exclusivo y rename. `bring` y `return` usan la cola y preparación
existentes, sin forzar conflictos ni cancelar preparación en curso.

El arranque adquiere un `flock` persistente en el directorio de datos real antes de iniciar Tauri o reconciliar.
El runtime común mantiene el lock mientras espera el fin de las colas; la UI
espera si otro dueño sigue activo. El socket Unix vive en un directorio privado
con nombre corto derivado de la ruta canónica y se retira únicamente bajo el lock.
La admisión serializa la selección de rutas y la inserción en la cola frente a
cambios de configuración y resolución de conflictos; no se mantiene durante el traslado. Un CLI usa el dueño
existente o inicia el runtime headless; espera el resultado y drena las colas.
Una desconexión después del envío se informa como resultado incierto, sin
repetir automáticamente el traslado.
