# kpilot: the rename and the Modern Terminal design

## Intent

k9s-rs becomes **kpilot**, and its screens take the look chosen from three Figma directions: **B · Modern Terminal** (lazygit-style panels, a refined palette, key chips). Users keep every key, every view and their config.

Design reference: Figma file "k9s-rs UI directions", page Modern Terminal (https://www.figma.com/design/0h6OlIwoYizQsuo9wG8cjI?node-id=2-2). The comparison and the reasons for B are in the section "Comparison · choose one direction" on the Premium page.

Two plans, run in this order, each shippable on its own:

1. `docs/superpowers/plans/2026-12-26-rename-to-kpilot.md`
2. `docs/superpowers/plans/2026-12-26-design-b-modern-terminal.md`

## Rename decisions

- Name `kpilot` everywhere a user types or reads it: crate, binary, library (`kpilot::`), completion, `--help`, error prefixes, config template, User-Agent, release assets, Homebrew formula, repository `github.com/charalamposlamprou/kpilot`.
- Name checked free on crates.io and Homebrew, with no Kubernetes project of that name on GitHub (2026-12-26).
- Existing users lose nothing:
  - Config: `$XDG_CONFIG_HOME/kpilot/config.toml` (else `~/.config/kpilot/config.toml`). When that file is absent and the old `k9s-rs/config.toml` exists, the old file is used, saved back to where it was read, and a one-time flash says `config read from <old path>; move it to <new path>`.
  - State (`state.toml`, `update.toml`): moved once from `<state>/k9s-rs/` to `<state>/kpilot/` with `fs::rename`, only when the new file is absent. A failed move falls back to reading the old file.
  - Log: `<state>/kpilot/kpilot.log` only.
  - Environment: `KPILOT_LOG` and `KPILOT_NO_UPDATE_CHECK`; the old `K9SRS_LOG` and `K9SRS_NO_UPDATE_CHECK` still work when the new one is unset.
  - Homebrew: the tap ships `formula_renames.json` with `{"k9s-rs": "kpilot"}`, so `brew upgrade` moves people across. The old tap name keeps working through GitHub's repository redirect.
  - PVC browser helper pods: new pods are named `kpilot-browse-…` and labelled `app.kubernetes.io/managed-by=kpilot`. They are deleted by name, so old pods need no special handling; their one-hour deadline ends them anyway.
  - Shell completion: `kpilot completion <shell>` generates for `kpilot`. Completions installed for `k9s-rs` must be regenerated; the README says so.
- Never renamed: the `PAST_HELP` blocks (they must match files on disk byte for byte), historical docs under `docs/` (plans, specs, benchmarks), past CHANGELOG entries.
- The README opens with "kpilot (formerly k9s-rs)" and keeps "Inspired by k9s".
- Version 0.52.0, with a CHANGELOG entry that explains the moves above.

## Design B decisions

The terminal keeps its own background: kpilot paints no panel or screen fills. Panels are set apart by rounded borders, focus by border colour, and selection by the existing cursor tint.

Palette (256-colour indexes, so it reads the same on any 256-colour terminal):

| Role | Dark (new default) | Light | High contrast |
|---|---|---|---|
| accent / focused border | 111 | 25 | LightCyan |
| inactive border | 239 | 250 | DarkGray |
| secondary text (`sub`, table header) | 146 | 242 | Gray |
| dim | 243 | 241 | Gray |
| ok | 151 | 28 | LightGreen |
| warn | 223 | 130 | LightYellow |
| error | 211 | 124 | LightRed |
| key text | 183 | 90 | LightMagenta |
| key chip background | 236 | 254 | none (keys keep `<k>`) |
| cursor tint | 236 | 254 | none (underline, as today) |
| error-line background (logs) | 52 | 224 | none |

`skin = "classic"` keeps today's dark palette for people who prefer it. `auto`, `dark`, `light` and `high-contrast` keep their meanings; `dark` and `auto`-on-dark get the new values.

Screen anatomy, top to bottom:

1. **Top bar.** A ` kpilot ` chip (accent background), the context pill, `ns <namespace>`, then `cluster · user` dim. On the right: `● live`, `⇄ N`, `k8s x.y`, as today. Narrow terminals drop items in today's give-way order, with the brand chip first and `cluster · user` second.
2. **Workspace.** An optional sidebar and the main panel.
   - **Sidebar.** 30 columns, shown when the terminal is at least 150 columns wide and neither compact nor fullscreen. Config `sidebar = "auto" | "always" | "never"`, default `auto`; `always` still hides it below 100 columns. It holds three panels:
     - `Context`: context, cluster, k8s version.
     - `Resources  :`: pulses, pods, deployments, statefulsets, daemonsets, jobs, cronjobs, services, configmaps, secrets, nodes, events. The top view's kind is highlighted. A count shows only when that kind's table is in the view stack and loaded.
     - `Namespaces  0-9`: `0 all` and the favourites, current one marked `●`.
     When the sidebar shows, the crumb line drops its namespace keys.
   - **Main panel.** A rounded border in the accent colour, the existing title on the left, and a status on the right: `<cursor+1> of <len>`, plus `· <n> failing` when rows have `Health::Error`.
3. **Crumb line.** Unchanged apart from the colour.
4. **Key bar.** The same two-row grid and priority logic. Each hint is drawn as a chip (` enter ` in key colour on the chip background) followed by its label in `sub`. The version reads `kpilot v0.52.0`.

Views:

- **Tables.** The header in `sub` with a `─` rule under it. STATUS starts with a glyph by health: `●` Ok (ok), `◐` Warn (warn), `✗` Error (error), `✓` Done (dim). The cursor row gets a `▍` in accent at its left edge.
- **Command prompt (`:`).** A centred popup instead of the top-left list:
  - Width `min(84, width - 4)`, title ` : command `.
  - The input row (`: po▎` plus the ghost) with `tab completes` on its right, then the suggestions (name, hint, tag on the right, picked row tinted), then a footer: `↑↓ choose  enter open  tab complete  esc close`.
  - The cells under the popup are drawn dimmed.
  - The `/` filter keeps today's prompt line.
- **Pulses.** Each tile gets its own rounded border; the tile `enter` opens has the focused border. The header line reads `<Kind>` left, `<total>` right. Bars use `━`. Warning rows start with `▲` in warn.
- **Logs.** With more than one container, a tab row shows each container and `all containers`; the current one is a chip, and the row ends with the hint `c next`. The right title reads `● following` (or `paused`), `· <n> errors`, `· <n> warnings`. ERROR lines get the error-line background.
- **Describe, YAML, explain, xray, help, confirm.** The new border, title and right-status treatment only.

Out of scope, possible later plans:

- CPU and MEM bars in the top bar (they need a cluster-wide metrics poll).
- A structured describe with cards.
- Moving focus into the sidebar with keys.
- Mouse support.
