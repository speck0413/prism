// House-style UI tokens: the same values as tokens.css (`--ui-*` names), as plain data plus the MUI theme
// options built from them. No React, no MUI import, no other imports, so tests and any bundler can use it.
//
// Components never hold a colour or a pixel font size: they use the `--ui-*` CSS variables from
// tokens.css, or `theme.ui` / `theme.palette` when the app uses MUI (see `muiThemeOptions` at the end).
// Edit tokens.css and this file together; `harness ui-check` lints the rest of the app.

export type ThemeMode = 'light' | 'dark' | 'system';
export type ResolvedThemeMode = 'light' | 'dark';

// =================================================================================================
// APP ACCENT: the ONE place an app changes its colour. Everything else stays as it is.
// Six values per mode. Rules:
//   contrast on main  >= 4.5:1      contrast on hover >= 4.5:1
//   fg on surface.paper and on soft >= 4.5:1
// Do not use a yellow, red or green that reads as a status (running, needsYou, error, ok).
// `initTheme()` writes these onto :root, over the defaults in tokens.css.
// =================================================================================================
export interface Accent {
  /** Primary button fill, switches, progress. */
  main: string;
  /** Primary button fill on hover and press. */
  hover: string;
  /** Text and icons on `main` and `hover`. */
  contrast: string;
  /** Links, focus ring, active tab underline: accent as text on a surface. */
  fg: string;
  /** Tinted fill: selected option card, active bottom-bar item. */
  soft: string;
  /** Selected row, pressed toggle. */
  selected: string;
}

export const ACCENT: Record<ResolvedThemeMode, Accent> = {
  light: { main: '#2458D3', hover: '#1D49B3', contrast: '#FFFFFF', fg: '#1D49B3', soft: '#E4ECFC', selected: '#DCE6FB' },
  dark: { main: '#3564DB', hover: '#3F6DE3', contrast: '#FFFFFF', fg: '#8FB0FF', soft: '#1B2747', selected: '#26365C' },
};
// =================================================================================================

/** The six statuses. Do not add a seventh: map the app's states onto these (ui-guide.md, UI-60). */
export const STATUS_NAMES = ['needsYou', 'waiting', 'usage', 'ok', 'error', 'running'] as const;
export type StatusName = (typeof STATUS_NAMES)[number];

export interface StatusColors {
  /** Text and icon on any surface. */
  fg: string;
  /** Tinted fill. */
  bg: string;
  border: string;
  /** Bar, strong button, left edge of a card. */
  solid: string;
  /** Text on `solid`. */
  onSolid: string;
}

export interface UiTokens {
  surface: { app: string; paper: string; raised: string; sunken: string };
  action: { hover: string; selected: string };
  text: { primary: string; secondary: string; disabled: string };
  border: { hairline: string; strong: string };
  primary: { main: string; hover: string; contrastText: string };
  accent: { fg: string; soft: string };
  status: Record<StatusName, StatusColors>;
  scrim: string;
  elevation: { 0: string; 1: string; 2: string; 3: string };
  radius: { control: number; card: number; panel: number; dialog: number; pill: number };
  motion: { fast: number; standard: number; slow: number; easing: string };
  font: { family: string; mono: string };
  /** Spacing steps in px. Only these steps are used. */
  space: { 1: 4; 2: 8; 3: 12; 4: 16; 6: 24; 8: 32 };
  /** Control heights in px with a mouse. With touch every control is at least `LAYOUT.touch`. */
  control: { compact: number; default: number; primary: number };
}

const FONT_FAMILY =
  '"Segoe UI Variable Text", "Segoe UI", system-ui, -apple-system, Roboto, "Helvetica Neue", sans-serif';
const FONT_MONO = '"Cascadia Mono", Consolas, ui-monospace, Menlo, monospace';

const shared = {
  radius: { control: 4, card: 6, panel: 10, dialog: 12, pill: 999 },
  motion: { fast: 120, standard: 200, slow: 320, easing: 'cubic-bezier(.2, 0, 0, 1)' },
  font: { family: FONT_FAMILY, mono: FONT_MONO },
  space: { 1: 4, 2: 8, 3: 12, 4: 16, 6: 24, 8: 32 },
  control: { compact: 28, default: 32, primary: 36 },
} as const;

export const UI_TOKENS: Record<ResolvedThemeMode, UiTokens> = {
  light: {
    surface: { app: '#F3F4F7', paper: '#FFFFFF', raised: '#FFFFFF', sunken: '#ECEEF2' },
    action: { hover: '#E9ECF2', selected: ACCENT.light.selected },
    text: { primary: '#1B1F27', secondary: '#586172', disabled: '#8D95A3' },
    border: { hairline: '#E1E4EA', strong: '#C5CAD3' },
    primary: { main: ACCENT.light.main, hover: ACCENT.light.hover, contrastText: ACCENT.light.contrast },
    accent: { fg: ACCENT.light.fg, soft: ACCENT.light.soft },
    status: {
      needsYou: { fg: '#B3261E', bg: '#FDE7E4', border: '#F0A8A0', solid: '#B3261E', onSolid: '#FFFFFF' },
      waiting: { fg: '#4A5362', bg: '#ECEEF2', border: '#C5CAD3', solid: '#586172', onSolid: '#FFFFFF' },
      usage: { fg: '#6B35C2', bg: '#F1E9FD', border: '#C9B1F2', solid: '#6B35C2', onSolid: '#FFFFFF' },
      ok: { fg: '#17693F', bg: '#E1F4E9', border: '#9AD3B3', solid: '#1A7F4B', onSolid: '#FFFFFF' },
      error: { fg: '#B3261E', bg: '#FDE7E4', border: '#F0A8A0', solid: '#B3261E', onSolid: '#FFFFFF' },
      running: { fg: '#8A4B00', bg: '#FFF1D6', border: '#E9B44C', solid: '#B45309', onSolid: '#FFFFFF' },
    },
    scrim: 'rgba(20, 24, 33, 0.42)',
    elevation: {
      0: 'none',
      1: '0 1px 2px rgba(20, 24, 33, 0.08)',
      2: '0 4px 14px rgba(20, 24, 33, 0.14)',
      3: '0 16px 48px rgba(20, 24, 33, 0.24)',
    },
    ...shared,
  },
  dark: {
    surface: { app: '#14161A', paper: '#1C1F25', raised: '#23272F', sunken: '#171A1F' },
    action: { hover: '#2A2F39', selected: ACCENT.dark.selected },
    text: { primary: '#E6E9EF', secondary: '#A3ACBA', disabled: '#6B7482' },
    border: { hairline: '#2E333D', strong: '#434A57' },
    primary: { main: ACCENT.dark.main, hover: ACCENT.dark.hover, contrastText: ACCENT.dark.contrast },
    accent: { fg: ACCENT.dark.fg, soft: ACCENT.dark.soft },
    status: {
      needsYou: { fg: '#FF9A8D', bg: '#3B1714', border: '#8A3129', solid: '#E5594B', onSolid: '#1F0503' },
      waiting: { fg: '#B4BCC9', bg: '#262A32', border: '#434A57', solid: '#8791A1', onSolid: '#14161A' },
      usage: { fg: '#C9AEFF', bg: '#2B2142', border: '#5B4691', solid: '#A583F5', onSolid: '#160B33' },
      ok: { fg: '#6FD9A4', bg: '#12301F', border: '#256B45', solid: '#3BB67A', onSolid: '#05210F' },
      error: { fg: '#FF9A8D', bg: '#3B1714', border: '#8A3129', solid: '#E5594B', onSolid: '#1F0503' },
      running: { fg: '#FFC66B', bg: '#3A2A0C', border: '#7A5718', solid: '#F2A93B', onSolid: '#1B1300' },
    },
    scrim: 'rgba(0, 0, 0, 0.6)',
    elevation: {
      0: 'none',
      1: '0 1px 2px rgba(0, 0, 0, 0.4)',
      2: '0 6px 18px rgba(0, 0, 0, 0.5)',
      3: '0 18px 56px rgba(0, 0, 0, 0.65)',
    },
    ...shared,
  },
};

/** Type scale: size / line height / weight in px. 12 px is the floor (UI-11). `phone` is the size
 *  used below `BREAKPOINTS.phone` and with touch; text a person types into is 16 px there (UI-37). */
export const TYPE = {
  h1: { size: 24, line: 32, weight: 600, phone: 22 },
  h2: { size: 20, line: 28, weight: 600, phone: 20 },
  h3: { size: 16, line: 22, weight: 600, phone: 17 },
  title: { size: 14, line: 20, weight: 600, phone: 16 },
  body: { size: 14, line: 20, weight: 400, phone: 16 },
  dense: { size: 13, line: 18, weight: 400, phone: 14 },
  label: { size: 13, line: 18, weight: 600, phone: 14 },
  caption: { size: 12, line: 16, weight: 400, phone: 12 },
  button: { size: 13, line: 18, weight: 600, phone: 15 },
  mono: { size: 12, line: 16, weight: 400, phone: 13 },
} as const;
export type TypeName = keyof typeof TYPE;

/** Window widths in CSS px. phone: width < 600. medium: 600 to 1023. wide: >= 1024. */
export const BREAKPOINTS = { phone: 600, wide: 1024 } as const;

/** Fixed sizes of the shell in px. */
export const LAYOUT = {
  /** Smallest touch target (UI-33). */
  touch: 44,
  /** Smallest pointer target (UI-33). */
  pointer: 24,
  /** Top bar: 40 with a mouse, 48 at phone width or with touch. */
  appBar: 40,
  appBarTouch: 48,
  bottomBar: 56,
  ribbonTabs: 40,
  ribbonCommands: 44,
  statusHeader: 56,
  statusBar: 24,
  sidePanel: 240,
  detailPanel: 340,
  /** Longest comfortable line of reading text. */
  readingWidth: 720,
  /** The phone-width pass of reviews and tests uses this viewport. */
  phoneViewport: { width: 390, height: 844 },
  /** The narrowest phone that must still work without sideways scrolling. */
  phoneMinWidth: 320,
} as const;

export const Z = { bar: 100, panel: 200, sheet: 300, dialog: 400, toast: 500 } as const;

const kebab = (s: string) => s.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);

/** The accent variables alone, as `initTheme` writes them onto :root. */
export function accentCssVariables(mode: ResolvedThemeMode): Record<string, string> {
  const a = ACCENT[mode];
  return {
    '--ui-primary': a.main,
    '--ui-primary-hover': a.hover,
    '--ui-primary-contrast': a.contrast,
    '--ui-accent-fg': a.fg,
    '--ui-accent-soft': a.soft,
    '--ui-action-selected': a.selected,
  };
}

/** Every colour variable of one theme. The same names and values as tokens.css. */
export function cssVariables(mode: ResolvedThemeMode): Record<string, string> {
  const t = UI_TOKENS[mode];
  const vars: Record<string, string> = {
    '--ui-surface-app': t.surface.app,
    '--ui-surface-paper': t.surface.paper,
    '--ui-surface-raised': t.surface.raised,
    '--ui-surface-sunken': t.surface.sunken,
    '--ui-action-hover': t.action.hover,
    '--ui-text-primary': t.text.primary,
    '--ui-text-secondary': t.text.secondary,
    '--ui-text-disabled': t.text.disabled,
    '--ui-border-hairline': t.border.hairline,
    '--ui-border-strong': t.border.strong,
    ...accentCssVariables(mode),
    '--ui-scrim': t.scrim,
    '--ui-elevation-1': t.elevation[1],
    '--ui-elevation-2': t.elevation[2],
    '--ui-elevation-3': t.elevation[3],
  };
  for (const name of STATUS_NAMES) {
    for (const [role, value] of Object.entries(t.status[name])) {
      vars[`--ui-status-${kebab(name)}-${kebab(role)}`] = value;
    }
  }
  return vars;
}

/** `var(--ui-status-ok-fg)` style references, for code that builds styles from a status name. */
export const STATUS_VAR: Record<StatusName, StatusColors> = Object.fromEntries(
  STATUS_NAMES.map((name) => [
    name,
    Object.fromEntries(
      (['fg', 'bg', 'border', 'solid', 'onSolid'] as const).map((role) => [
        role,
        `var(--ui-status-${kebab(name)}-${kebab(role)})`,
      ]),
    ),
  ]),
) as unknown as Record<StatusName, StatusColors>;

// -------------------------------------------------------------------------------------------------
// Light / dark / system (UI-94 to UI-97)
// -------------------------------------------------------------------------------------------------

const STORAGE_KEY = 'ui-theme';

export function resolveMode(mode: ThemeMode): ResolvedThemeMode {
  if (mode !== 'system') return mode;
  return typeof matchMedia === 'function' && matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
}

/** The stored choice; `system` when nothing is stored or storage is not available. */
export function getThemeMode(): ThemeMode {
  try {
    const stored = localStorage.getItem(STORAGE_KEY);
    if (stored === 'light' || stored === 'dark' || stored === 'system') return stored;
  } catch {
    // Private windows and some embedded web views have no storage: fall through to `system`.
  }
  return 'system';
}

function apply(mode: ThemeMode): void {
  const root = document.documentElement;
  const resolved = resolveMode(mode);
  if (mode === 'system') root.removeAttribute('data-theme');
  else root.setAttribute('data-theme', mode);
  for (const [name, value] of Object.entries(accentCssVariables(resolved))) {
    root.style.setProperty(name, value);
  }
  // The browser bar and the phone status bar take the colour of the top bar.
  let meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
  if (!meta) {
    meta = document.createElement('meta');
    meta.name = 'theme-color';
    document.head.append(meta);
  }
  meta.content = UI_TOKENS[resolved].surface.paper;
}

export function setThemeMode(mode: ThemeMode): void {
  try {
    localStorage.setItem(STORAGE_KEY, mode);
  } catch {
    // Not stored; the choice still holds for this visit.
  }
  apply(mode);
}

/** Call once, before the first render. Applies the stored choice and follows the system live. */
export function initTheme(): void {
  apply(getThemeMode());
  if (typeof matchMedia === 'function') {
    matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
      if (getThemeMode() === 'system') apply('system');
    });
  }
}

// -------------------------------------------------------------------------------------------------
// MUI (only for apps that use React + MUI). Returns plain options, so this file needs no MUI import:
//
//   import { createTheme, type ThemeOptions } from '@mui/material/styles';
//   const theme = createTheme(muiThemeOptions(resolveMode(getThemeMode())) as ThemeOptions);
//
// Add once, in ui/src/theme/mui.d.ts:
//   declare module '@mui/material/styles' {
//     interface Theme { ui: UiTokens }
//     interface ThemeOptions { ui?: UiTokens }
//   }
// -------------------------------------------------------------------------------------------------

const TOUCH = `@media (max-width: ${BREAKPOINTS.phone - 1}px), (pointer: coarse)`;

function variant(name: TypeName, family: string): Record<string, unknown> {
  const t = TYPE[name];
  return {
    fontFamily: family,
    fontSize: `${t.size / 16}rem`,
    lineHeight: `${t.line}px`,
    fontWeight: t.weight,
    letterSpacing: 0,
    [TOUCH]: { fontSize: `${t.phone / 16}rem`, lineHeight: `${Math.round(t.phone * 1.45)}px` },
  };
}

export function muiThemeOptions(mode: ResolvedThemeMode): Record<string, unknown> {
  const t = UI_TOKENS[mode];
  const family = t.font.family;
  const shadows = ['none', t.elevation[1], t.elevation[2], t.elevation[3]];
  while (shadows.length < 25) shadows.push(t.elevation[3]);
  const touchHeight = { [TOUCH]: { minHeight: LAYOUT.touch } };
  return {
    ui: t,
    spacing: 4,
    shape: { borderRadius: t.radius.control },
    breakpoints: { values: { xs: 0, sm: BREAKPOINTS.phone, md: BREAKPOINTS.wide, lg: 1280, xl: 1600 } },
    palette: {
      mode,
      background: { default: t.surface.app, paper: t.surface.paper },
      text: t.text,
      divider: t.border.hairline,
      action: { hover: t.action.hover, selected: t.action.selected, disabled: t.text.disabled },
      primary: { main: t.primary.main, dark: t.primary.hover, contrastText: t.primary.contrastText },
      success: { main: t.status.ok.solid, contrastText: t.status.ok.onSolid },
      warning: { main: t.status.needsYou.solid, contrastText: t.status.needsYou.onSolid },
      error: { main: t.status.error.solid, contrastText: t.status.error.onSolid },
      info: { main: t.primary.main, contrastText: t.primary.contrastText },
    },
    typography: {
      fontFamily: family,
      htmlFontSize: 16,
      fontSize: 14,
      h1: variant('h1', family),
      h2: variant('h2', family),
      h3: variant('h3', family),
      subtitle1: variant('title', family),
      subtitle2: variant('label', family),
      body1: variant('body', family),
      body2: variant('dense', family),
      caption: variant('caption', family),
      button: { ...variant('button', family), textTransform: 'none' },
    },
    shadows,
    transitions: {
      duration: { shortest: t.motion.fast, shorter: t.motion.fast, short: t.motion.standard, standard: t.motion.standard, complex: t.motion.slow },
      easing: { easeInOut: t.motion.easing, easeOut: t.motion.easing },
    },
    components: {
      MuiCssBaseline: {
        styleOverrides: {
          ':root': { ...cssVariables(mode), colorScheme: mode },
          ':focus-visible': { outline: `2px solid ${t.accent.fg}`, outlineOffset: 1 },
        },
      },
      MuiButtonBase: { defaultProps: { disableRipple: true } },
      MuiPaper: { styleOverrides: { root: { backgroundImage: 'none' } } },
      MuiButton: {
        defaultProps: { disableElevation: true },
        styleOverrides: {
          root: { minHeight: t.control.default, ...touchHeight },
          sizeSmall: { minHeight: t.control.compact, ...touchHeight },
          sizeLarge: { minHeight: t.control.primary, [TOUCH]: { minHeight: LAYOUT.touch + 4 } },
        },
      },
      MuiIconButton: { styleOverrides: { root: { minWidth: t.control.compact, minHeight: t.control.compact, [TOUCH]: { minWidth: LAYOUT.touch, minHeight: LAYOUT.touch } } } },
      MuiOutlinedInput: {
        styleOverrides: {
          root: { minHeight: t.control.default, ...touchHeight },
          // 16 px on phones: a smaller field makes iOS zoom the page on focus (UI-37).
          input: { [TOUCH]: { fontSize: '1rem' } },
          notchedOutline: { borderColor: t.border.strong },
        },
      },
      MuiMenuItem: { styleOverrides: { root: { minHeight: t.control.default, borderRadius: t.radius.control, ...touchHeight } } },
      MuiListItemButton: { styleOverrides: { root: touchHeight } },
      MuiTab: { styleOverrides: { root: { textTransform: 'none', minHeight: LAYOUT.ribbonTabs, ...touchHeight } } },
      MuiChip: { styleOverrides: { root: { height: 22, borderRadius: t.radius.pill, fontSize: '0.75rem' } } },
      MuiTooltip: { defaultProps: { enterDelay: 400 }, styleOverrides: { tooltip: { fontSize: '0.75rem' } } },
      MuiDialog: { styleOverrides: { paper: { borderRadius: t.radius.dialog, boxShadow: t.elevation[3] } } },
      MuiMenu: { styleOverrides: { paper: { borderRadius: t.radius.panel, boxShadow: t.elevation[2] } } },
      MuiPopover: { styleOverrides: { paper: { borderRadius: t.radius.panel, boxShadow: t.elevation[2] } } },
      MuiLinearProgress: { styleOverrides: { root: { height: 6, borderRadius: 3 } } },
      MuiTableCell: { styleOverrides: { root: { fontSize: '0.8125rem', padding: '8px 10px' }, head: { fontSize: '0.75rem', fontWeight: 600, color: t.text.secondary } } },
    },
  };
}
