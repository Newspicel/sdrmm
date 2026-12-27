---
title: Workspaces and presets
description: Workspaces, collaboration, undo, templates, examples, presets, bookmarks, and band plans.
---

| Concept | Stores | Use |
|---|---|---|
| Workspace | Nodes, wires, Rack layout, radio settings, band plan | Full setup (one active per server) |
| Template | Channels and outputs for the selected Device | Fast setup on your radio |
| Example | Complete built-in workspace with a Note | Learning a patch (**No radio** uses signal generator) |
| Preset | Open radio settings and channels | Restore radio state without changing nodes |
| Bookmark | Frequency, label, optional mode and group | One-click tuning, or a group to copy into a Scanner |

## Workspaces

Switch, duplicate, export (JSON), and import workspaces from the top bar. Switching changes the active workspace for every connected client.

- **Collaboration:** connected browsers share the live canvas with visible cursors and selections. Separate edits merge; conflicting edits to one field keep the last write.
- **Undo (`Ctrl`/`⌘ Z`):** per-author (100 steps) on the live engine. Rapid changes to one control collapse into a single step.
- **Copy and paste (`Ctrl`/`⌘ C`/`V`):** uses the system clipboard across workspaces and windows and keeps internal wires. Pasted Devices need a radio selected.
- **Notes:** **Tools → Note** stores markdown on the canvas and exports with the workspace.
- **Secrets:** webhook, database, and chat credentials live in the server database and never export.

## Templates, examples, and band plans

- **Templates** (**Library → Templates**) retune the selected Device and add nodes; incompatible templates are greyed out.
- **Examples** (**Library → Examples**) import as new workspaces even without their radios.
- **Bands** sets the ITU region (default Region 1), searches allocations, and toggles the Scope **Ruler** (click an allocation to tune).
