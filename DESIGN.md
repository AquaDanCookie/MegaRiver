# MegaRiver Design Direction

Reading this as: desktop download and transfer manager for MEGA users, in a calm Material 3 style inspired by RayBurst, dial ENERGY 1 / RHYTHM 2 / MOTION 2.

## Identity

- **Product:** MegaRiver, a fast native Rust fork of MegaBasterd.
- **Voice:** Direct, technical, calm. Every label describes an exact action or state. No hype, no marketing copy, no em dashes.
- **Identity Motif:** A restrained two-wave geometric river mark in the sidebar header paired with a thin flow-progress bar on active transfers.

## Dials

- **ENERGY 1 (Calm):** Utilitarian clarity first. Quiet tonal surfaces let transfer progress and error states stand out immediately.
- **RHYTHM 2 (Balanced):** Consistent unified sidebar paired with a varied main workspace (compact toolbar, structured task rows, expandable detail inspector, and focused settings panels).
- **MOTION 2 (Functional transitions):** Smooth progress interpolation, sidebar selection transitions, and modal open/close transitions with zero idle loops or pulsing dots.

## Color System (R-01, R-21, R-25, R-29)

Active palette is capped at 2 neutral tonal families + 1 user-customizable accent (defaulting to MegaBasterd's logo red) + semantic status colors only where status is shown.

### Default Accent: MegaBasterd Red
- `#BE3127`: the hue of MegaBasterd's spade logo (`#ED2314` in `pica_roja_big.png`), toned down to 66% saturation / 45% lightness because the original was too bright across a whole UI. One color for the app icon, sidebar mark (black waves, 3.7:1, above the 3:1 graphics need) and the accent fill in both themes: buttons, selected tabs, progress bars, speed line. White text on it: 5.7:1.
- Accent text: every accent gets an `accent_text` variant, shifted toward white (dark theme) or black (light theme) until it reaches 4.5:1 on the background, sidebar and cards. For MegaBasterd red that is `#D16E67` (dark) / `#BE3127` unchanged (light). Used for nav labels, counts, focus rings, links and status text.

### Customizable Accent Presets (all WCAG AA verified)
- **MegaBasterd (Default):** fill `#BE3127` in both themes
- **Coral:** `#C83228` (light) / `#F06458` (dark)
- **Cobalt:** `#2558B8` (light) / `#6B9EFF` (dark)
- **Teal:** `#0E6F68` (light) / `#4AC2B8` (dark)
- **Amber:** `#9A5500` (light) / `#E89B3C` (dark)
- **Plum:** `#7B3B96` (light) / `#C68AE0` (dark)
- **Custom Hex:** User-pickable accent with automatic readable foreground calculation.

### Tonal Surfaces
- **Light Mode:**
  - App background: `#F6F5F3`
  - Sidebar surface: `#ECEAE6`
  - Card / elevated surface: `#FFFFFF`
  - Subtle border: `#DCD8D2`
  - Primary text: `#1C1B19` (contrast > 15:1)
  - Secondary text: `#5C5852` (contrast > 6.3:1)
- **Dark Mode:**
  - App background: `#141517`
  - Sidebar surface: `#1B1C20`
  - Card / elevated surface: `#222429`
  - Subtle border: `#32353D`
  - Primary text: `#F1F0EE` (contrast > 14:1)
  - Secondary text: `#A8A49E` (contrast > 6.5:1)

## Layout and Hierarchy (R-05, R-11, R-12, R-14)

- **Unified Sidebar (RayBurst-inspired):** Fixed-width sidebar on the left containing the MegaRiver mark, transfer views (Active, Completed, All, Uploads, History), then the tools (Accounts, Streaming, SmartProxy, Tools, Settings), and a live throughput footer. All ten fit at the default window size; shorter windows scroll and hide the speed graph.
- **Main Workspace:** Built around the primary decision a user makes in a download manager: add links, monitor active speed/progress, pause/resume/cancel, or inspect why a transfer stalled.
- **Radius Scale (R-11):**
  - Window corners, cards and panels: `14px` (adjustable via UI customizer: Sharp `6px`, Standard `14px`, Soft `20px`). Window corners go square when maximized. When not maximized the app is inset by a 2px transparent ring: at fractional display scales KWin bleeds the window edge into a pixel column it does not repaint during moves, and an opaque edge leaves trails.
  - Buttons, inputs, menus and the speed graph: `10px` (Sharp `4px`, Soft `16px`; proportional to scale, never uniform pills everywhere)
  - Progress bars: fully rounded ends (radius = half the bar height)
- **Elevation (R-12):** Flat tonal layering with 1px hairline borders on cards; subtle shadow reserved only for modal dialogs so foreground focus is clear.

## Typography (R-06)

- Clean proportional sans-serif for all headings, navigation, and labels.
- Tabular numeric alignment for file sizes, transfer speeds, percentages, and ETAs so live updates do not jitter horizontally.
- No large monospace headings and no wide-tracked uppercase headers.

## Key Decisions Log (R-31)

- **Why MegaBasterd red as the default?** Anchors the fork to MegaBasterd's recognizable logo while keeping surfaces calm and letting the user switch themes or accents freely.
- **Why a unified sidebar?** Matches RayBurst's focused desktop ergonomics so task filters, SmartProxy, and settings stay one click away without top-bar clutter.
- **Why flat tonal surfaces instead of heavy shadows or blur?** Download managers stay open for hours; calm contrast and crisp borders reduce visual fatigue and keep CPU/GPU usage minimal.
- **Why custom vector icons in Rust?** Guarantees crisp rendering at any DPI, zero external asset bloat, and consistent stroke weight across every control.
- **Why an inspector drawer instead of cramming columns into rows?** Keeps task rows scannable (name, progress, speed, primary action) while exposing slot counts, active proxy, file path, and stream URL on demand.
- **Why an account list next to a file tree?** The question on that page is which account holds a file or has room for one, so both answers stay visible at once.
- **Why always-visible scroll bars?** Several pages hold more than fits. A bar that only appears on hover hid that.
- **Why confirm only some actions?** Anything that deletes, publishes or shares a session asks first and names what it affects. Emptying a whole account needs its address typed in.
- **Why does every control change on hover?** It shows what can be clicked before clicking it. Fills shift by a fixed step in the direction that keeps their text at 4.5:1 or better, in both themes and all accents. A test hovers every control and fails if one stays the same.
