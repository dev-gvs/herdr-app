// Run with Node 24 and a T3 checkout with its workspace dependencies installed.
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const source = pathToFileURL(resolve(process.argv[2], "packages/shared/src") + "/");
const { BUILT_IN_THEMES, getThemeColorsForAppearance } = await import(new URL("themePalettes.ts", source));
const { themeColorToHex } = await import(new URL("themeColors.ts", source));
const folder = new URL("../defaults/themes/", import.meta.url);

for (const theme of BUILT_IN_THEMES) {
  for (const mode of ["dark", "light"]) {
    const palette = getThemeColorsForAppearance(theme, mode);
    const c = Object.fromEntries(Object.entries(palette).map(([role, value]) => {
      const hex = themeColorToHex(value);
      if (!hex) throw new Error(`Invalid ${theme.id} ${mode} ${role}: ${value}`);
      return [role, hex];
    }));
    // T3's terminal uses one ANSI palette per appearance across all themes.
    const { ansi, colors: base } = JSON.parse(readFileSync(new URL(`t3-code-${mode}.json`, folder)));
    const name = theme.id.startsWith("t3-") ? theme.id : "t3-" + theme.id;
    const colors = {
      background: c.canvas, foreground: c.text, canvas: c.chrome, chrome: c.toolbar,
      surface: c.surface, raised: c.surfaceRaised, popover: c.surfaceOverlay,
      hover: c.accentSurface, selected: c.sidebarRowSelected, border: c.border,
      input: c.input, muted: c.mutedForeground, dim: c.secondaryLabel, placeholder: c.placeholder,
      accent: c.accent, accent_foreground: c.accentForeground, ring: c.focus,
      solid: c.text, solid_foreground: c.canvas, selection: c.terminalSelection,
      working: c.updateForeground, blocked: c.errorForeground, done: base.done,
      idle: c.iconMuted, unknown: c.iconMuted, info: base.info, destructive: c.error,
      warning: c.warningForeground, secondary: c.muted, control: c.toolbarControl,
      toolbar_border: c.toolbarBorder, toolbar_foreground: c.toolbarForeground,
      toolbar_hover: c.toolbarControlHover, sidebar: c.sidebar, sidebar_foreground: c.sidebarForeground,
      sidebar_muted: c.sidebarMutedForeground, sidebar_hover: c.sidebarRowHover,
      sidebar_border: c.sidebarBorder, sidebar_control: c.sidebarControlSurface,
      message: c.messageSurface, message_foreground: c.messageForeground,
      message_action: c.messageAction, message_action_foreground: c.messageActionForeground,
      message_action_hover: c.messageActionHover, fence: c.codeBackground, fence_foreground: c.codeForeground,
      search_match: c.searchMatchBackground, search_active: c.searchMatchActiveBackground,
    };
    if (name === "t3-chat" && mode === "light") {
      colors.inline_code = c.messageSurface;
      colors.inline_code_foreground = c.messageForeground;
    }
    const output = {
      background: c.terminalBackground, foreground: c.terminalForeground,
      selection: c.terminalSelection, cursor: c.terminalCursor, ansi, colors,
    };
    writeFileSync(new URL(`${name}-${mode}.json`, folder), JSON.stringify(output, null, 2) + "\n");
  }
}
