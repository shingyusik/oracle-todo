import { promises as fs } from "node:fs";
import { execFileSync } from "node:child_process";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { workbenchCopy } from "@/design/copy";
import { workbenchLayout } from "@/design/layout";
import { designTokens } from "@/design/tokens";

async function readSource(relativePath: string): Promise<string> {
  const source = await fs.readFile(path.join(process.cwd(), relativePath), "utf8");
  // Assertions below are written with LF, but git hands out CRLF working copies
  // on Windows.
  return source.replace(/\r\n/g, "\n");
}

function cssBlockAt(source: string, start: number): string {
  const openingBrace = source.indexOf("{", start);
  if (openingBrace < 0) throw new Error("CSS block opening brace not found");
  let depth = 0;
  for (let index = openingBrace; index < source.length; index += 1) {
    if (source[index] === "{") depth += 1;
    if (source[index] === "}") {
      depth -= 1;
      if (depth === 0) return source.slice(start, index + 1);
    }
  }
  throw new Error("CSS block closing brace not found");
}

async function collectSourceFiles(relativeDir: string): Promise<string[]> {
  const absoluteDir = path.join(process.cwd(), relativeDir);
  const entries = await fs.readdir(absoluteDir, { withFileTypes: true });
  const files: string[] = [];

  for (const entry of entries) {
    const relativePath = path.join(relativeDir, entry.name);
    if (entry.isDirectory()) {
      files.push(...(await collectSourceFiles(relativePath)));
    } else if (/\.(ts|tsx)$/.test(entry.name)) {
      files.push(relativePath);
    }
  }

  return files;
}

describe("design system boundaries", () => {
  it("keeps Health dialog fieldsets borderless and textareas fixed", async () => {
    const css = await readSource("src/styles/globals.css");

    expect(css).toContain(
      ".confirmation-dialog form > fieldset {\n  min-width: 0;\n  margin: 0;\n  border: 0;\n  padding: 0;\n}",
    );
    expect(css).toContain(
      ".confirmation-dialog .field-label textarea {\n  resize: none;\n}",
    );
    expect(css).toContain(
      ".ledger-account-settings-checkbox,\n.field-checkbox {\n  display: inline-flex;",
    );
    expect(css).toContain(
      ".ledger-account-settings-checkbox input,\n.field-checkbox input {\n  width: 16px;\n  height: 16px;\n  margin: 0;\n}",
    );
  });

  it("exposes non-empty tokens, copy, and layout constants", () => {
    expect(designTokens.colors.aloe).toBe("#173b25");
    expect(designTokens.colors.aloeStrong).toBe("#1ed760");
    expect(workbenchCopy.brandName).toBe("Raven");
    expect(workbenchCopy.panels).not.toHaveProperty("dashboard");
    expect(workbenchCopy.panels).not.toHaveProperty("timeline");
    expect(workbenchCopy.panels).not.toHaveProperty("trends");
    expect(workbenchCopy.panels).not.toHaveProperty("reports");
    expect(workbenchLayout.mainSidebarWidthPx).toBe(64);
  });

  it("keeps the dark palette synchronized and readable on all surfaces", async () => {
    const css = await readSource("src/styles/globals.css");
    expect(css).toContain("color-scheme: dark;");
    for (const [key, value] of Object.entries(designTokens.colors)) {
      const name = key.replace(/[A-Z]/g, (letter) => `-${letter.toLowerCase()}`).replace(/([a-z])(\d)/g, "$1-$2");
      expect(css).toContain(`--color-${name}: ${value};`);
    }
    const luminance = (hex: string) => {
      const channels = hex.slice(1).match(/../g)!.map((channel) => {
        const value = parseInt(channel, 16) / 255;
        return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
      });
      return channels[0] * 0.2126 + channels[1] * 0.7152 + channels[2] * 0.0722;
    };
    const contrast = (foreground: string, background: string) => {
      const a = luminance(foreground);
      const b = luminance(background);
      return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
    };
    const c = designTokens.colors;
    for (const surface of [c.canvasCream, c.canvasLight, c.surfaceRaised, c.surfaceHover, c.aloe]) {
      for (const text of [c.ink, c.shade50, c.shade60, c.shade70]) {
        expect(contrast(text, surface), `${text} on ${surface}`).toBeGreaterThanOrEqual(4.5);
      }
    }
    for (const background of [c.aloeStrong, c.shade60, c.dangerText]) {
      expect(contrast(c.onAccent, background)).toBeGreaterThanOrEqual(4.5);
    }
    expect(contrast(c.borderControl, c.surfaceRaised)).toBeGreaterThanOrEqual(3);
  });

  it("keeps raw hex colors out of feature components", async () => {
    const files = await collectSourceFiles("src/features");
    const violations: string[] = [];

    for (const file of files) {
      const source = await fs.readFile(path.join(process.cwd(), file), "utf8");
      if (/#[0-9a-fA-F]{3,8}\b/.test(source)) {
        violations.push(file);
      }
    }

    expect(violations).toEqual([]);
  });

  it("keeps the one-column tree sidebar at the typed total width", async () => {
    const source = await readSource("src/styles/globals.css");
    const totalSidebarWidth =
      workbenchLayout.mainSidebarWidthPx +
      workbenchLayout.separatorRailWidthPx +
      workbenchLayout.subSidebarWidthPx;

    expect(source).toContain(
      `--workbench-total-sidebar-width: ${totalSidebarWidth}px;`,
    );
    expect(source).toContain(
      `@media (max-width: ${workbenchLayout.mobileBreakpointPx - 1}px)`,
    );
    expect(source).toContain(
      "grid-template-columns: var(--workbench-total-sidebar-width) minmax(0, 1fr);",
    );
    expect(source).not.toContain(
      ".workbench-nav-grid",
    );
    expect(source).toContain(".tree-sidebar {\n  display: flex;\n  flex-direction: column;");
    expect(source).not.toContain(".tree-sidebar {\n    display: grid;");
  });

  it("keeps the mobile navigation header inside the drawer", async () => {
    const source = await readSource("src/styles/globals.css");
    const mobileBreakpoint = workbenchLayout.mobileBreakpointPx - 1;
    const mobileDrawerQuery =
      `@media (max-width: ${mobileBreakpoint}px) {\n  .workbench-shell {`;
    const mobileDrawerStart = source.indexOf(mobileDrawerQuery);

    expect(mobileDrawerStart).toBeGreaterThan(-1);

    const mobileDrawerStyles = cssBlockAt(source, mobileDrawerStart).replace(
      /\/\*[\s\S]*?\*\//g,
      "",
    );
    const mobileDrawerBody = mobileDrawerStyles.slice(
      mobileDrawerStyles.indexOf("{") + 1,
      mobileDrawerStyles.lastIndexOf("}"),
    );

    expect(mobileDrawerBody).not.toMatch(/^\s*@/m);

    expect(mobileDrawerStyles).toMatch(
      /\n  \.workbench-nav\s*\{[^}]*width:\s*min\(320px, calc\(100vw - 24px\)\);/,
    );
    expect(mobileDrawerStyles).toMatch(
      /\n  \.workbench-nav-close\s*\{[^}]*flex:\s*0 0 auto;/,
    );
  });

  it("uses the Raven asset as the favicon", async () => {
    const source = await readSource("src/app/layout.tsx");

    expect(source).toContain('icon: "/raven-mark.png"');
  });

  it("proxies the unified API to an injectable Raven development server", () => {
    const output = execFileSync(
      process.execPath,
      [
        "--input-type=module",
        "--eval",
        'import config from "./next.config.mjs"; console.log(JSON.stringify(await config.rewrites()));',
      ],
      {
        cwd: process.cwd(),
        encoding: "utf8",
        env: {
          ...process.env,
          NODE_ENV: "development",
          RAVEN_API_URL: "http://127.0.0.1:3999",
        },
      },
    );

    expect(JSON.parse(output.trim())).toEqual([
      {
        source: "/api/:path*",
        destination: "http://127.0.0.1:3999/api/:path*",
      },
    ]);
  });

  it("exports the workbench as static files for release artifacts", async () => {
    const source = await readSource("next.config.mjs");

    expect(source).toContain('output: "export"');
    expect(source).toContain("rewrites()");
    expect(source).not.toContain("/todo-engine/");
  });

  it("enables the API rewrite only for the development server", () => {
    function configKeys(nodeEnv: "development" | "production"): string[] {
      const output = execFileSync(
        process.execPath,
        [
          "--input-type=module",
          "--eval",
          'import config from "./next.config.mjs"; console.log(JSON.stringify(Object.keys(config)));',
        ],
        {
          cwd: process.cwd(),
          encoding: "utf8",
          env: { ...process.env, NODE_ENV: nodeEnv },
        },
      );
      return JSON.parse(output.trim()) as string[];
    }

    expect(configKeys("development")).toContain("rewrites");
    expect(configKeys("production")).not.toContain("rewrites");
  });

  it("keeps tree hierarchy guides visible in the sidebar", async () => {
    const source = await readSource("src/styles/globals.css");

    expect(source).toContain(".tree-sidebar-children {\n  margin-left: 22px;\n  border-left: 1px solid var(--color-hairline-light);");
    expect(source).toContain(".tree-sidebar-leaves {\n  margin-left: 14px;\n  border-left: 1px solid var(--color-hairline-light);");
  });

  it("keeps a collapsed-state indicator on tree parent buttons", async () => {
    const source = await readSource("src/styles/globals.css");

    expect(source).toContain(
      ".tree-sidebar-parent[aria-expanded=\"false\"] > svg {\n  transform: rotate(-90deg);",
    );
  });

  it("keeps select text clear of the native dropdown arrow", async () => {
    const source = await readSource("src/styles/globals.css");

    expect(source).toContain(
      "select {\n  padding-right: 28px;",
    );
  });

  it("defines CSS variables that are used without fallbacks", async () => {
    const source = await readSource("src/styles/globals.css");
    const definitions = new Set(
      Array.from(source.matchAll(/--[A-Za-z0-9_-]+\s*:/g), ([match]) =>
        match.slice(0, match.indexOf(":")).trim(),
      ),
    );
    const missingDefinitions = Array.from(
      new Set(
        Array.from(source.matchAll(/var\(\s*(--[A-Za-z0-9_-]+)([^)]*)\)/g))
          .filter(([, name, suffix]) => !suffix.includes(",") && !definitions.has(name))
          .map(([, name]) => name),
      ),
    ).sort();

    expect(missingDefinitions).toEqual([]);
  });

  it("opts nested detail sub-fields out of the label/control two-column grid", async () => {
    const source = await readSource("src/styles/globals.css");

    // `.detail-properties-list .field-label` makes every field label a
    // `140px | control` row. A field nested inside one of those rows already has
    // its own label column, so it must reset back to a single stacked column --
    // otherwise 140px eats the width, the control track collapses to 0, and the
    // input renders at its intrinsic ~21px on top of the label text.
    for (const field of [".recurrence-field", ".materialize-field"]) {
      expect(source).toContain(
        `.detail-properties-list ${field} {\n  display: grid;\n  grid-template-columns: 1fr;`,
      );
    }
  });

  it("shows disabled detail save actions as unavailable", async () => {
    const source = await readSource("src/styles/globals.css");

    expect(source).toContain(
      ".detail-actions button:disabled {\n  cursor: not-allowed;",
    );
  });

  it("keeps empty tag inputs clickable", async () => {
    const source = await readSource("src/styles/globals.css");

    expect(source).not.toContain(
      ".tag-input:not(:focus-within) input[data-empty=\"true\"]",
    );
    expect(source).not.toContain(
      ".field-label .tag-input:not(:focus-within) input[data-empty=\"true\"]",
    );
  });

  it("keeps the Markdown note outside the property grid with scoped typography", async () => {
    const css = await readSource("src/styles/globals.css");

    expect(css).toContain(".detail-note {\n  display: grid;");
    expect(css).toContain(
      ".markdown-note-surface hr {\n  margin: 1.5em 0;\n  border: 0;\n  border-top: 1px solid var(--color-hairline-light);",
    );
  });

  it("keeps table tag dropdowns clear of the horizontal scroll clip", async () => {
    const source = await readSource("src/styles/globals.css");

    expect(source).toContain(
      ".items-section:has(.tag-dropdown) {\n  padding-bottom: 280px;",
    );
  });

  it("keeps daily planner columns top-aligned when one side has more items", async () => {
    const source = await readSource("src/styles/globals.css");

    expect(source).toContain(
      ".daily-planner-scheduled-grid {\n  display: grid;\n  grid-template-columns: repeat(2, minmax(0, 1fr));\n  align-items: start;",
    );
  });

  it("keeps weekly item rows inside day cards", async () => {
    const source = await readSource("src/styles/globals.css");

    expect(source).toMatch(
      /\.weekly-day-grid \.planner-card-list,\n\.weekly-day-grid \.planner-card-list li\s*\{[^}]*min-width:\s*0;/s,
    );
    expect(source).toContain(
      ".weekly-day-grid .planner-card > .planner-card-list + .planner-card-list {\n  margin-top: 7px;\n}",
    );
    expect(source).toContain(
      ".weekly-day-grid .planner-card > .planner-card-list > h3 {\n  margin-bottom: 0;\n}",
    );
  });

  it("keeps planner period cards motion-safe and dependency-free", async () => {
    const css = await readSource("src/styles/globals.css");

    expect(css).toContain(
      ".period-carousel-arrow {\n  position: relative;\n  z-index: 1;",
    );
    expect(css).toContain(".period-carousel-card");
    expect(css).toContain("@media (prefers-reduced-motion: reduce)");
    expect(css).toContain(".period-carousel-card {\n    transition: none;");
    expect(css).toContain(".period-carousel-card[data-position=\"selected\"] {\n    transform: none;");
    expect(css).toContain(".period-carousel-card[data-position=\"previous\"],\n  .period-carousel-card[data-position=\"next\"] {\n    transform: none;");
    expect(css).not.toContain("animation-library");
  });

  it("places the mobile drawer reduced-motion override after its transition", async () => {
    const css = await readSource("src/styles/globals.css");
    const transition = css.indexOf("transition: transform 160ms ease;");
    const override = css.indexOf(
      `@media (prefers-reduced-motion: reduce) and (max-width: ${
        workbenchLayout.mobileBreakpointPx - 1
      }px)`,
    );

    expect(transition).toBeGreaterThan(-1);
    expect(override).toBeGreaterThan(transition);
    expect(css.slice(override)).toMatch(
      /\.workbench-nav\s*\{\s*transition:\s*none;/,
    );
  });

  it("keeps toolbar buttons at a 44px touch target", async () => {
    const styles = await readSource("src/styles/globals.css");
    const block = cssBlockAt(styles, styles.indexOf(".items-toolbar-button {"));

    expect(block).toMatch(/min-width:\s*44px/);
    expect(block).toMatch(/min-height:\s*44px/);
  });

  it("keeps planner group controls compact and headerless", async () => {
    const panel = await readSource(
      "src/features/workbench/ui/PlannerGroupPanel.tsx",
    );
    const styles = await readSource("src/styles/globals.css");

    expect(panel).not.toContain("planner-group-header");
    expect(panel).not.toContain("<Check size={18}");
    expect(panel.match(/<Check size=\{15\}/g)).toHaveLength(2);
    expect(styles).toContain(".planner-group-setting-rows > button");
    expect(styles).toMatch(
      /\.planner-group-setting-rows > button[^}]*font-size:\s*13px/,
    );
    expect(styles).toMatch(
      /\.planner-group-count[^}]*font-size:\s*12px/,
    );
    expect(styles).toMatch(
      /\.planner-group-row[^}]*min-height:\s*32px/,
    );
    expect(styles).toMatch(
      /\.planner-control-dropdown-compact[^}]*width:\s*min\(320px, calc\(100vw - 24px\)\)/,
    );
    expect(styles).toMatch(
      /\.planner-control-dropdown-compact[^}]*min-width:\s*0/,
    );
    expect(styles).toMatch(
      /\.planner-control-dropdown-compact \.planner-group-settings-panel[^}]*width:\s*100%/,
    );
    expect(styles).toContain(
      "min-width: min(540px, calc(100vw - 24px));",
    );
    expect(styles).not.toContain(".planner-group-popover");
    expect(styles).not.toContain(".planner-group-inline-options");
  });

  it("keeps goal period calendar dependency-free", async () => {
    const source = await readSource("src/features/workbench/ui/MainPanel.tsx");

    expect(source).toContain("GoalPeriodCalendar");
    expect(source).toContain("CalendarDateGrid");
    expect(source).not.toContain("react-datepicker");
    expect(source).not.toContain("@fullcalendar");
  });

  it("scrolls the tree sidebar without overlapping the sidebar footer", async () => {
    const styles = await readSource("src/styles/globals.css");
    const sidebarBlock = cssBlockAt(styles, styles.indexOf(".tree-sidebar {"));
    const sidebarChildrenBlock = cssBlockAt(
      styles,
      styles.indexOf(".tree-sidebar > * {"),
    );
    const footerBlock = cssBlockAt(styles, styles.indexOf(".sidebar-footer {"));

    expect(sidebarBlock).toMatch(/min-height:\s*0;/);
    expect(sidebarBlock).toMatch(/overflow-y:\s*auto;/);
    expect(sidebarBlock).toMatch(/overscroll-behavior:\s*contain;/);
    expect(sidebarChildrenBlock).toMatch(/flex-shrink:\s*0;/);
    expect(footerBlock).toMatch(/background:\s*var\(--color-canvas-cream\);/);
  });
});
