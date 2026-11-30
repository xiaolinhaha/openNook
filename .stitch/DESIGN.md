---
name: openNook Native Island
colors:
  primary: "#0a84ff"
  background: "#000000"
  surface: "#1c1c1e"
  surfaceRaised: "#2c2c2e"
  text: "#f5f5f7"
  textSecondary: "#a1a1a6"
  success: "#30d158"
  warning: "#ff9f0a"
  error: "#ff453a"
---

# Design System: openNook Native Island

Project ID: 7629676853865999007

## 1. Visual Theme & Atmosphere

Reconstruct the existing native macOS notch utility, based on the supplied home screenshot and repository views. Small, dense, legible utility surfaces attach to the top of the display. The island has a flat top, concave shoulders, a camera exclusion area and deeply rounded bottom corners. Most of the surrounding desktop remains empty.

The screenshot's home composition takes precedence over the older module screenshots. Retain the colorful, individually styled cards within its black shell. Other modules retain their existing compact layouts. Settings use a separate native window. This is a record of the current product, rather than a new visual direction.

## 2. Color Palette & Roles

### Primary Foundation
Island black #000000; standard surface #1c1c1e; raised surface #2c2c2e; hairline border #ffffff1f. The configured graphite variation uses shell #161618, surface #232326, raised #313135 and accent #98989f. Preserve the screenshot's black outer island.

Settings: sidebar #0c0c0d, content #16171a, card #1e2025, separator/selection #282b33, active control #3d6df5.

### Accent & Interactive
System blue #0a84ff; purple #bf5af2; cyan #64d2ff. Home network card uses its existing purple surface, magenta edge and amber usage bar. Music uses its existing lime #00f57a. Card styles are independent, not a global recoloring.

### Typography & Text Hierarchy
Primary #f5f5f7; secondary #a1a1a6; tertiary #6e6e73. Settings text #f2f2f3 and secondary #8e8e93.

### Functional States
Success/available quota #30d158; warning/timer #ff9f0a; error/remove #ff453a. CPU blue, GPU purple, memory orange and storage turquoise #64e9d2. Calendar elapsed cells #39c96a, today #9be9b5, future #292b2e.

## 3. Typography Rules

Use the native system sans stack (-apple-system, BlinkMacSystemFont, SF Pro Text, Noto Sans, sans-serif); Stitch fallback NOTO_SANS supports Chinese. Native labels are mostly 10–15 px; captions 9–12 px; settings titles 22–26 px. Weights 400, 500, 600 and 700. Telemetry uses tabular numerals. Chinese labels are retained; product names remain English. Scale the whole native panel consistently when illustrating it in a larger canvas.

## 4. Component Stylings

Buttons: small icon buttons and capsule presets; settings controls about 32 px high, inputs radius 10 px. Hover fills #ffffff0d. Focus is visible. Active status badges combine an icon with a label.

Cards: original home cards radius 14–16 native points; settings groups radius 12; map panels radius 18. Use thin edges and shallow vertical shading on home cards. Container silhouette uses larger bottom corners. Avoid applying card borders to the freestanding home clock/calendar.

Navigation: compact icon tabs at top left, selected icon on a small raised tile; settings gear at top right. Settings window has a 190 px sidebar, ten icon-and-label categories and native traffic lights.

Domain components: horizontal quota bars, four circular telemetry rings, a seven-column calendar grid, a minimal digital clock, two provider status rows, album art and transport controls, dot-matrix world maps, a circular timer and file thumbnail tiles.

## 5. Layout Principles

The current island configuration is 600 native points wide. Use one top-aligned island per desktop canvas, approximately 1200 px wide at 2× presentation scale; never stretch utility content over the whole desktop. The supplied home has two rows: Codex and MAP cards plus clock/calendar above; network, four telemetry rings, battery and launch shortcuts below. Preserve the broad camera gap in the header.

Native settings window: 880×640 with 190 px sidebar, grouped rows at least 52 px high. Spacing mostly 4, 6, 8, 10, 12, 14, 16, 18 and 24 px. Expanded native panel padding 10–18 px. App launcher uses seven columns and pagination. File shelf tiles are approximately 100 px wide.

Desktop-first utility; preserve compact dimensions and dense alignment. Generation may use a 1440×900 presentation canvas, keeping the native surface proportional. Screens are independent states with realistic sample data, never claims of live telemetry.

## 6. Notes for Stitch Generation

Reuse this project-level design system for every screen. Prompts provide screen layout, existing labels and content only. Reproduce existing functions. Home screenshot sample values: Codex completed, GPT-6.2 Sol, 37% quota; MAP GPT and Gemini idle; 16:09; 2°–12°; network 68%; CPU 93%, GPU 47%, memory 94%, storage 77%; battery 100%.

Source evidence: crates/nook/src/theme.rs, settings.rs, island.rs, file_shelf.rs, crates/nook/home/layout.json, crates/nook/mods/*/main.js and assets/screens/*.png. Rendering effects such as audio-responsive shaders and live orbital paths are represented as static design states.
