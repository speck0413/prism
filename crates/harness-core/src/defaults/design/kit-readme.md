# House style kit

The owner's UI style and usability guidance, in files you can drop into a project. It is generated
by `harness design kit <dir>` (add `--force` to overwrite); the harness is the single source of
truth, so change the built-in files there, not here.

| Folder | What it is |
|---|---|
| `guide/ui-guide.md` | The full UI guide: rules `UI-nn` and the house style `HS-nn` |
| `guide/usability.md` | The usability guide: rules `UX-nn` with sources |
| `guide/markdown-guide.md` | Rules `MD-nn` for editing and showing markdown |
| `guide/egui.md` | The same tokens and rules translated for egui 0.35 |
| `cards/ui-card.md`, `cards/egui-card.md` | The short cards agents get on every UI task |
| `web/tokens.css` | Design tokens as `--ui-*` variables, light and dark |
| `web/base.css` | The `ui-*` component classes |
| `web/shell.html` | The app frame: tab row, ribbon, sidebar, tabbed main, bottom panel, status bar |
| `web/tokens.ts` | The same tokens as data, plus `muiThemeOptions(mode)` for MUI `createTheme` |
| `egui/theme.rs` | `apply_house_style(ctx, dark)`: the tokens as egui `Visuals` and `Style` |
| `NOTICE` | Licences of the fonts and icons the guides name |

## Web (plain HTML or any framework)

1. Copy `web/tokens.css` and `web/base.css` to `src/theme/`, and `web/shell.html` to `index.html`.
2. Link `tokens.css` first, then `base.css`. Use the `ui-*` classes and `var(--ui-*)` values; write no
   colour literal and no font size under 12 px outside the theme folder.
3. Keep the app frame from the shell. Change only the six accent values in `tokens.css`.
4. Run `harness ui-check` in the project. It lints the style rules (colour literals, small fonts,
   inline colours, remote assets, focus outlines, viewport) and exits 1 with `file:line: [UI-nn]` lines.

## React and MUI

Do the web steps, then copy `web/tokens.ts` to `src/theme/tokens.ts`:

```ts
import { createTheme, type ThemeOptions } from '@mui/material/styles';
import { muiThemeOptions, resolveMode, getThemeMode, initTheme } from './theme/tokens';

initTheme(); // once, before the first render
export const theme = createTheme(muiThemeOptions(resolveMode(getThemeMode())) as ThemeOptions);
```

Add a `mui.d.ts` so `theme.ui` is typed:
`declare module '@mui/material/styles' { interface Theme { ui: UiTokens } interface ThemeOptions { ui?: UiTokens } }`.

## egui

Copy `egui/theme.rs` to `src/theme.rs`. It needs only `egui`.

```rust
mod theme;
// at start-up and whenever the theme changes:
theme::apply_house_style(&cc.egui_ctx, dark);
```

Embed Noto Sans Regular and Bold and Hack, pass them to `theme::install_fonts`, then call
`apply_house_style` again. Read `guide/egui.md` for the shell, sizes and widgets.

## Checks and agents

- `harness ui-check [paths]` is the style lint (web files). Options: `--theme DIR`, `--floor PX`.
- `harness ctx load design:ui`, `design:usability`, `design:egui` print the guides to an agent.
- A project's `.harness/harness.toml` records `[design] ui = "web" | "web-react" | "egui" | "none"`;
  for a UI project the first task is "Apply the house style".
