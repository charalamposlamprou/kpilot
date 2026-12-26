# Design B · Modern Terminal Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** kpilot's screens take the chosen Figma direction: a refined palette, a top bar with a brand chip, an optional sidebar, a focused main panel with a right-hand status, key chips, a centred command popup, bordered Pulses tiles and log tabs. Every key and view stays as it is.

**Architecture:** The palette and new style functions go in `src/ui/theme.rs`, and every later task draws through them. Each other task changes one drawing unit:

| Unit | File |
|---|---|
| top bar | `ui/mod.rs::header_line` |
| key grid | `ui/mod.rs` hint and grid functions |
| main block | the new `ui/frame.rs` |
| sidebar | the new `ui/sidebar.rs` |
| command popup | `ui/mod.rs::draw_suggestions`/`draw_prompt` |
| Pulses | `ui/pulses.rs` |
| logs | `ui/logs.rs` |

Layout changes happen only in `ui/mod.rs::draw`. App state gains one config value (`sidebar`) and no new keys.

**Tech Stack:** Rust 2024, ratatui (`Block::title_top(... .right_aligned())`, `BorderType::Rounded`), insta snapshots (text only), buffer-style assertions for colour.

**Spec:** docs/superpowers/specs/2026-12-26-kpilot-design-b-design.md (section "Design B decisions"); Figma page Modern Terminal.

## Global Constraints

- Run after `2026-12-26-rename-to-kpilot.md`: the crate is `kpilot`, and snapshots are named `kpilot__*`.
- No background fills on screens or panels. Only the existing cursor tint, the key chips, the brand chip, the context pill and the log error-line background set a `bg`.
- Palette values: the spec's table, exactly. `skin = "classic"` is today's `Palette::dark()`, unchanged.
- Glyphs: health `●` `◐` `✗` `✓`; cursor bar `▍`; table rule `─`; Pulses bar `━`; warning `▲`.
- Sidebar: 30 columns. With `sidebar = "auto"` it shows at width ≥ 150; with `"always"`, at width ≥ 100; with `"never"`, never. It is never shown in compact or fullscreen mode.
- Popup: width `min(84, area.width - 4)`; title ` : command `; footer `↑↓ choose  enter open  tab complete  esc close`; the cells under it get `Modifier::DIM`.
- High contrast: no chip background (hints keep `<key> what`), no error-line background, and the cursor keeps today's underline.
- Every existing keybinding and help text is unchanged. Snapshot changes are accepted only when the new text is what this plan specifies.
- Full gate after every task: `cargo fmt --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked`.

## Review Focus

1. **At 80×24,** the minimum k9s-rs supports today: no sidebar, the top bar gives way without cutting the live state, the popup fits with at least 3 suggestions, and the key grid keeps `?` and `q`. Test in Tasks 3 and 6.
2. **A light terminal background** (`skin = "light"`): the chips, the tint and the borders all use light-palette values, with no dark index left behind. Test in Task 1.
3. **Very long context or namespace names** (63 characters) in the sidebar are cut with `…` inside 30 columns and never push the border. Test in Task 5.
4. **Compact and fullscreen modes** drop the sidebar, and fullscreen keeps the main panel's border rules as today. Test in Task 5.
5. **A one-container pod's logs** show no tab row, so no line is lost to it. Test in Task 8.

---

### Task 1: The palette and style functions

**Files:**
- Modify: `src/ui/theme.rs`
- Modify: `src/config.rs` (`Skin::Classic`, parse `"classic"`, name, TEMPLATE comment line, PAST_HELP procedure)
- Modify: `src/app/config_view.rs` (if it lists skins)
- Test: `src/ui/theme.rs` `#[cfg(test)]`, `src/config.rs` tests

**Interfaces:**
- Produces:
  - New `Palette` fields:
    - `border: Color`
    - `sub: Color`
    - `key_fg: Color`
    - `chip_bg: Option<Color>`
    - `error_line_bg: Option<Color>`
  - `Palette::classic()`, which equals today's `dark()` with `border = dim`, `sub = dim`, `key_fg = accent`, `chip_bg = None`, `error_line_bg = None`.
  - New style functions:
    - `pub fn focus() -> Style` (accent)
    - `pub fn border()`, which now uses `current().border`
    - `pub fn sub() -> Style`
    - `pub fn chip() -> Style`: `key_fg` + bold, with `chip_bg` when it is `Some`
    - `pub fn brand() -> Style`: `on_accent` on `accent`, bold
    - `pub fn error_line() -> Style`
    - `pub fn health(h: Health) -> (char, Style)`, mapping to `('●', ok)`, `('◐', warn)`, `('✗', error)`, `('✓', dim)`

- [ ] **Step 1: Write the failing tests**
  - `Palette::dark()` holds the spec's dark column: `accent == Indexed(111)`, `border == Indexed(239)`, `sub == Indexed(146)`, `key_fg == Indexed(183)`, `chip_bg == Some(Indexed(236))`, `error_line_bg == Some(Indexed(52))`, `ok == Indexed(151)`, `warn == Indexed(223)`, `error == Indexed(211)`.
  - The same check for `light()` and `high_contrast()` (RF 2).
  - `Palette::classic().accent == Indexed(37)`.
  - `Skin::parse("classic") == Some(Skin::Classic)`, and `for_skin(Skin::Classic, true) == Palette::classic()`.
  - `health(Health::Error) == ('✗', Style::new().fg(current().error))`.
- [ ] **Step 2:** Run `cargo test --locked theme:: config::`. Expected: FAIL, missing fields and variants.
- [ ] **Step 3:** Implement. Add `skin = "classic"` to the TEMPLATE's skin comment line, following the PAST_HELP re-pin procedure.
- [ ] **Step 4:** Run the full gate. Snapshots should not change: they are text. Expected: PASS.
- [ ] **Step 5:** Commit `Modern Terminal palette; classic keeps the old one`.

### Task 2: Key chips and the version label

**Files:**
- Modify: `src/ui/mod.rs` (`hint`, `write`, `hint_line`, `grid_lines`, `version_line`, and the width arithmetic in `fit_hints`/`place`)
- Test: `src/ui/tests.rs`, snapshots

**Interfaces:**
- Consumes: `theme::chip()`, `theme::sub()`, `Palette::chip_bg`.
- Produces: `fn hint_spans(key: &str, what: &str) -> Vec<Span<'static>>`. With a chip background, it returns ` key ` as a chip, a space, then `what` in `sub`. Without one, it returns `<key> what`, as today. Every hint width comes from this function.

- [ ] **Step 1: Write the failing tests**
  - `key_chips_carry_the_key_on_the_chip_background`: render pods at 120×30. The cell of `l` in ` l ` has `bg == Indexed(236)`, and ` logs` follows in `fg == Indexed(146)`.
  - `high_contrast_keeps_bracketed_keys`: under `theme::with(Palette::high_contrast(), …)` the bottom rows contain `<l> logs`.
  - `version_reads_kpilot`: the last row ends with `kpilot v0.52.0`.
  - At 80 columns, the grid still shows `?` and `q` (RF 1).
- [ ] **Step 2:** Run `cargo test --locked ui::tests::key_`. Expected: FAIL.
- [ ] **Step 3:** Implement `hint_spans` and route every hint through it. `fit_hints` and `place` measure with `Line::width()` of its result.
- [ ] **Step 4:** Run `cargo test --locked`. Review the `.snap.new` files with `cargo insta review`: accept only `<k> x` → ` k  x` and the version text.
- [ ] **Step 5:** Run the full gate, then commit `Key hints as chips`.

### Task 3: The top bar

**Files:**
- Modify: `src/ui/mod.rs` (`header_line`, `Shape`, the give-way steps)
- Test: `src/ui/tests.rs` (existing `narrow_header_*` tests stay green), snapshots

**Interfaces:**
- Consumes: `theme::brand()`.
- Produces: `Shape` gains `brand: bool` and `who: bool` (`cluster · user`). They give way first and second, before today's steps.

- [ ] **Step 1: Write the failing tests**
  - `top_bar_at_180_has_brand_context_ns_and_who`: the first row starts with ` kpilot `, which has `bg == accent`. Then come the context pill, `ns shop`, and `kind-kind · kind-kind`.
  - `top_bar_at_80_drops_brand_then_who_and_keeps_live`: at 80 columns there is no ` kpilot ` and no `·`, and the row still ends with `● live` (RF 1).
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement. Keep every existing `Shape` step after the two new ones.
- [ ] **Step 4:** Run the full gate. Accept only header-row changes in the snapshots.
- [ ] **Step 5:** Commit `Top bar: brand chip and namespace pill`.

### Task 4: The main panel frame, table header rule, health glyphs and cursor bar

**Files:**
- Create: `src/ui/frame.rs`
- Modify: `src/ui/mod.rs` (register the module)
- Modify: `src/ui/table.rs`, `src/ui/text.rs`, `src/ui/logs.rs`, `src/ui/explain.rs`, `src/ui/xray.rs`, `src/ui/pulses.rs` (their `Block::bordered()` calls)
- Test: `src/ui/tests.rs`, snapshots

**Interfaces:**
- Produces: `pub fn main_block<'a>(title: Line<'a>, status: Option<Line<'a>>) -> Block<'a>`. It returns a rounded block in `theme::focus()`, with the title on the left and the status `right_aligned()`.
- Table status: `fn table_status(view: &TableView) -> Option<Line<'static>>`, giving `"{cursor+1} of {len}"` plus `" · {n} failing"` in error when any row has `Health::Error`. It returns `None` while loading.
- The table header is followed by a row of `─` in `theme::border()`, so the data area is one row shorter. `height` in `table::draw` becomes `area.height.saturating_sub(4)`.
- The STATUS cell, found by its column name, is drawn as `"{glyph} {text}"` with the glyph styled by `theme::health(row.health)`. Every row reserves one leading column. The cursor row draws `▍` there in accent; other rows leave it blank.

- [ ] **Step 1: Write the failing tests**
  - `the_main_panel_border_is_the_accent_colour`: the top-left `╭` cell has `fg == accent`.
  - `the_table_status_counts_position_and_failures`: four pods, one with Health::Error, cursor on the second. The first row ends with `2 of 4 · 1 failing ╮`.
  - `status_glyphs_follow_health`: the CrashLoopBackOff row's status starts with `✗ ` and the Running row's with `● `.
  - `the_cursor_row_has_a_bar`: the cursor row's first inner cell is `▍` with `fg == accent`.
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement, and replace each view's block with `main_block`. Pulses and logs pass `None` for the status until Tasks 7 and 8.
- [ ] **Step 4:** Run `cargo test --locked`. This task changes many snapshots: accept only the rule row, the glyphs, the `▍`, and the right-hand status.
- [ ] **Step 5:** Run the full gate, then commit `Main panel: focus border, status on the right, health glyphs`.

### Task 5: The sidebar

**Files:**
- Create: `src/ui/sidebar.rs`
- Modify: `src/ui/mod.rs` (`draw` splits `body` horizontally; `draw_crumbs` drops the namespace keys when the sidebar shows)
- Modify: `src/config.rs`: `pub sidebar: Option<SidebarMode>` with `enum SidebarMode { Auto, Always, Never }`, parsed from `"auto" | "always" | "never"`, top level only; TEMPLATE line `# sidebar = "auto"` via the PAST_HELP procedure; a `:config` row
- Modify: `src/app/mod.rs`: `pub sidebar: SidebarMode` on `App`, set from config
- Test: `src/ui/tests.rs`, `src/config.rs` tests, snapshots

**Interfaces:**
- Consumes: `main_block` style for panel borders (inactive: `theme::border()`), `theme::sub()`.
- Produces:
  - `pub fn width_for(mode: SidebarMode, area_width: u16, compact: bool, fullscreen: bool) -> u16`. It returns `30` or `0` per the Global Constraints.
  - `pub fn draw(buf: &mut Buffer, area: Rect, app: &App)`, which draws three stacked rounded panels with these titles:
    - ` Context `, 3 rows: context, cluster, `k8s x.y`
    - ` Resources  : `, taking the rest of the height
    - ` Namespaces  0-9 `, with `0 all` plus the favourites
  - `fn resource_count(app: &App, kind: &str) -> Option<usize>`, which reads `TableModel::total()` from a loaded table of that kind in `app.views`.

- [ ] **Step 1: Write the failing tests**
  - `width_for`: `Auto` gives 0 at width 149 and 30 at 150. `Always` gives 30 at width 100 and 0 at 99. `Never` always gives 0. `compact` or `fullscreen` gives 0 (RF 4).
  - `sidebar_shows_at_160`: pods in `shop` with favourites `[shop, default]`. The left 30 columns show `╭ Context`, a ` Pods` row in the cursor tint with `▍`, `12` beside Pods once the table is loaded, and `● shop` under Namespaces. The crumb line no longer shows `<1> shop`.
  - `sidebar_cuts_long_names`: a 63-character context name is cut to fit, ends with `…`, and the panel's right border stays at column 29 (RF 3).
  - Config: `sidebar = "never"` parses, `sidebar = "left"` errors and names the key, and `:config` lists the row with its source.
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement. In `draw`, use `let [side, main] = Layout::horizontal([Length(w), Min(0)]).areas(body)`. The popup, suggestions and overlays still use the full `body`.
- [ ] **Step 4:** Run `cargo test --locked`. The existing snapshots render at widths below 150, so none should change. Add an insta snapshot `sidebar_160x40`.
- [ ] **Step 5:** Run the full gate, then commit `Sidebar: context, resources and namespaces`.

### Task 6: The command popup

**Files:**
- Modify: `src/ui/mod.rs` (`draw_prompt` draws only `PromptKind::Filter`; `draw_suggestions` becomes `draw_command_popup` for `PromptKind::Command`)
- Modify: `src/ui/mod.rs::draw`: `prompt_h` counts only the filter prompt
- Test: `src/ui/tests.rs` (`prompt_with_completion`, `prompt_list_at_80x24` and `prompt_list_shrinks_and_never_leaves_its_place` get new expectations), snapshots

**Interfaces:**
- Consumes: `overlay::centered` (make it `pub(crate)`), `theme::focus()`, `theme::chip()`.
- Produces: `fn draw_command_popup(frame: &mut Frame, area: Rect, app: &App)`. Its height is `min(suggestions + 5, area.height - 2)`, with these rows:
  - the border
  - the input
  - the suggestions
  - a blank row
  - the footer
  - the border
  
  It puts the cursor after the typed input, inside the popup.

- [ ] **Step 1: Write the failing tests**
  - `command_popup_is_centred_with_input_and_footer`: at 120×30, typing `:po` shows a box titled ` : command `, centred, with a row starting `: po` and the footer text exactly as in the Global Constraints.
  - `cells_under_the_popup_are_dimmed`: a table cell outside the box keeps its style, and one cell to the box's left on the same row has `Modifier::DIM`.
  - `the_cursor_sits_after_the_input_in_the_popup`: `frame.cursor_position` is at the input row, x = input start + 2.
  - At 80×24, at least 3 suggestions show (RF 1).
  - `/` still draws today's top prompt line.
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement. Apply the dim modifier by setting `Modifier::DIM` on every buffer cell of `area` before drawing the popup. Clear the popup rect with `Clear`.
- [ ] **Step 4:** Run `cargo test --locked`, and review the prompt snapshots: accept only the popup layout.
- [ ] **Step 5:** Run the full gate, then commit `Command popup in the middle of the screen`.

### Task 7: Pulses tiles

**Files:**
- Modify: `src/ui/pulses.rs` (`tile`, `bar`, `tile_lines`, `warnings`, `draw`)
- Test: `src/ui/tests.rs`, the pulses snapshots (`pulses__*`)

**Interfaces:**
- Consumes: `main_block` (status: `updated <age> ago` when known), `theme::border()`, `theme::focus()`.
- Produces: `tile_lines` gives today's lines + 2 (the border). The focused tile (the one `enter` opens) has a `theme::focus()` border; the others use `theme::border()`. The header line is `<Kind>` left and `<total>` right inside the tile. Bars draw `━`, and warning rows start with `▲ `.

- [ ] **Step 1: Write the failing tests**
  - `pulses_tiles_have_their_own_borders`: in the mixed-cluster fixture at 120×40, each tile shows `╭` and its kind and count on one row, and the focused tile's `╭` is the accent colour.
  - `pulses_warnings_start_with_a_triangle`: the first warning row starts with `▲`.
  - At 80 columns, tiles still wrap as today, one per row at least.
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --locked`. Accept the `pulses__*` snapshot changes only for the borders, glyphs and header layout.
- [ ] **Step 5:** Run the full gate, then commit `Pulses: bordered tiles`.

### Task 8: Log tabs, status and error lines

**Files:**
- Modify: `src/ui/logs.rs` (`draw`, `severity_style`)
- Test: `src/ui/tests.rs`, the logs snapshots

**Interfaces:**
- Consumes: `main_block`, `theme::chip()`, `theme::error_line()`, and the `LogView` container list and current choice (read what `Action::Container` cycles; no new state).
- Produces:
  - `fn tabs(view: &LogView) -> Option<Line<'static>>`. It returns `None` for a single container; otherwise each container name and `all containers`, the current one as a chip, ending with `  c next` in `sub`.
  - The status: `● following` (or `paused`), `· {n} error(s)`, `· {n} warning(s)`, singular for 1. The counts come from the lines held.
  - ERROR lines (by `severity_style`'s rule) get `theme::error_line()` across the full row width.

- [ ] **Step 1: Write the failing tests**
  - `logs_show_container_tabs_for_two_containers`: a pod with `checkout` and `envoy`; the first inner row reads `checkout  envoy  all containers  c next`, with `checkout` as the chip.
  - `one_container_has_no_tab_row`: the first inner row is the first log line (RF 5).
  - `log_status_counts_errors_and_warnings`: lines with 2 ERROR and 1 WARN give a top row ending `● following · 2 errors · 1 warning ╮`. With 1 ERROR and 3 WARN it ends `· 1 error · 3 warnings ╮`.
  - `error_lines_get_the_error_background`: a cell beyond the text on an ERROR row has `bg == Indexed(52)`.
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --locked` and accept only the logs changes.
- [ ] **Step 5:** Run the full gate, then commit `Logs: container tabs, status, error lines`.

### Task 9: Docs and a visual check

**Files:**
- Modify: `README.md` (a "Look" paragraph naming the skins, `sidebar`, and the Figma reference)
- Modify: `CHANGELOG.md` (the next version's entry)
- Modify: `src/ui/help.rs` (only if a help line names a changed element; keys are unchanged)

- [ ] **Step 1:** Run `scripts/tui_snap.py` (the repo's terminal snapshot script) against `scripts/dev-cluster.sh` at 180×50 and 80×24. Compare by eye with the Figma page Modern Terminal: the top bar, sidebar, main panel, key chips, popup, Pulses and logs.
- [ ] **Step 2:** Fix any visual mismatch in the task that owns that unit, using that task's test style.
- [ ] **Step 3:** Update the README and CHANGELOG, run the full gate, then commit `Document the Modern Terminal look`.
