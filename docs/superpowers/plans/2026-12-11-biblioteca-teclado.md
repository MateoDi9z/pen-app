# Biblioteca y teclado: plan de implementación

**Objetivo:** ordenar proyectos sin mouse y consultar bibliotecas de varios discos sin confundir los destinos.

**Arquitectura:** la vista de Rust expone discos e IDs y guarda el orden en la lista existente de proyectos. Svelte filtra por disco después de aplicar ese orden. Sin nuevas dependencias.

**Diseño:** `docs/superpowers/specs/2026-12-11-orden-biblioteca-design.md`. La navegación con Tab, el foco de diálogos y los atajos también alcanzan las acciones existentes.

- [x] En `commands.rs` y `lib.rs`, exponer `drives`, `projects[].drive_id` y `reorder_projects(ids)`. Probar orden persistente, IDs inválidos y proyectos archivados en carpetas temporales.
- [x] En `OrderDialog.svelte`, guardar solo al confirmar, permitir arrastrar y mover con teclado manteniendo el foco. Cancelar conserva el orden.
- [x] En `Modal.svelte` y `app.css`, contener y restaurar el foco; revisar controles existentes y hacer visibles los atajos de la biblioteca.
- [x] En `Column.svelte`, `ProjectCard.svelte`, `Header.svelte` y los diálogos, usar el estado del disco correcto, indicar alcance de transferencias y distinguir columnas vacías. Verificar dos discos con uno desconectado.
- [x] Actualizar `docs/DESIGN.md`; ejecutar `just test`, `just check` y la compilación del frontend.
