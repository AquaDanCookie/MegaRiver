# MegaRiver Design Direction

Reading this as: desktop download and transfer manager for MEGA users, in a calm Material 3 style inspired by RayBurst, dial ENERGY 1 / RHYTHM 2 / MOTION 2.

## Identity

- **Product:** MegaRiver, a fast native Rust fork of MegaBasterd.
- **Voice:** Direct, technical, calm. Every label describes an exact action or state. No hype, no marketing copy, no em dashes.
- **Identity Motif:** A restrained two-wave geometric river mark in the title bar paired with a thin flow-progress bar on active transfers.

## Dials

- **ENERGY 1 (Calm):** Utilitarian clarity first. Quiet tonal surfaces let transfer progress and error states stand out immediately.
- **RHYTHM 2 (Balanced):** Consistent unified sidebar paired with a varied main workspace (compact toolbar, structured task rows, expandable detail inspector, and focused settings panels).
- **MOTION 2 (Functional transitions):** Smooth progress interpolation, sidebar selection transitions, and modal open/close transitions with zero idle loops or pulsing dots.

## Color System (R-01, R-21, R-25, R-29)

Active palette is capped at 2 neutral tonal families + 1 user-customizable accent (defaulting to MegaBasterd's logo red) + semantic status colors only where status is shown.

### Default Accent: MegaBasterd Red
- `#BE3127`: the hue of MegaBasterd's spade logo (`#ED2314` in `pica_roja_big.png`), toned down to 66% saturation / 45% lightness because the original was too bright across a whole UI. One color for the app icon, title bar mark (black waves, 3.7:1, above the 3:1 graphics need) and the accent fill in both themes: buttons, selected tabs, progress bars, speed line. White text on it: 5.7:1.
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
Nothing has an outline. Each kind of surface has its own tone, so fills alone tell them apart. The one exception is the ring around whatever has the keyboard focus.

| Tone | Used for | Light | Dark |
|---|---|---|---|
| Background | the page | `#F4F2EF` | `#16171A` |
| Sidebar | sidebar and title bar | `#EAE7E2` | `#1C1D21` |
| Surface | cards, details panel | `#FFFFFF` | `#24262B` |
| Raised | menus, dialogs, messages | `#FFFFFF` | `#2B2D33` |
| Control | buttons, unticked boxes, slider rails | `#DCD6CE` | `#383B44` |
| Control, hovered | the same under the pointer | `#CDC6BC` | `#464A55` |
| Field | text fields, file trees, progress tracks | `#E6E3DD` | `#0E0F11` |
| Primary text | names, values, buttons | `#1C1B19` | `#F1F0EE` |
| Secondary text | labels, hints, icons | `#5C5852` | `#A8A49E` |

Text reaches 4.5:1 on every tone it is used on. Tests check this for all themes and accents.

## Layout and Hierarchy (R-05, R-11, R-12, R-14)

- **Unified Sidebar (RayBurst-inspired):** Fixed-width sidebar on the left containing the main button, transfer views (Active, Completed, All, Uploads, History), then the tools (Accounts, Streaming, SmartProxy, Tools, Settings), and a live throughput footer. All ten fit at the default window size; shorter windows scroll and hide the speed graph.
- **Main Workspace:** Built around the primary decision a user makes in a download manager: add links, monitor active speed/progress, pause/resume/cancel, or inspect why a transfer stalled.
- **Radius Scale (R-11):**
  - Window corners, cards and panels: `14px` (adjustable via UI customizer: Sharp `6px`, Standard `14px`, Soft `20px`). Window corners go square when maximized. When not maximized the app is inset by a 2px transparent ring: at fractional display scales KWin bleeds the window edge into a pixel column it does not repaint during moves, and an opaque edge leaves trails.
  - Buttons, inputs, menus and the speed graph: `10px` (Sharp `4px`, Soft `16px`; proportional to scale, never uniform pills everywhere)
  - Progress bars: fully rounded ends (radius = half the bar height)
- **Elevation (R-12):** Flat tonal layering without outlines. Only what floats above the page (menus, dialogs, messages) has a shadow.

## Typography (R-06)

- Ubuntu Regular for text and Ubuntu Medium for headings and names. egui ships only Ubuntu Light, which is too thin at these sizes.
- Body text and buttons are 14 px, details 13 px, tags 12.5 px, page titles 22 px. The text size setting scales all of them, and nothing goes below 12 px.
- Tabular numeric alignment for file sizes, transfer speeds, percentages, and ETAs so live updates do not jitter horizontally.
- No large monospace headings and no wide-tracked uppercase headers.

## Key Decisions Log (R-31)

- **Why MegaBasterd red as the default?** Anchors the fork to MegaBasterd's recognizable logo while keeping surfaces calm and letting the user switch themes or accents freely.
- **Why a unified sidebar?** Matches RayBurst's focused desktop ergonomics so task filters, SmartProxy, and settings stay one click away without top-bar clutter.
- **Why flat tonal surfaces instead of heavy shadows or blur?** Download managers stay open for hours; calm contrast reduces visual fatigue and keeps CPU/GPU usage minimal.
- **Why solid icons from a font?** Outlined icons turned into blobs at 15 px. Solid Material Icons keep their shape at small sizes and any display scale, and the font with only the icons in use is 3 KB. Arrows for the queue order are drawn as triangles, and the window buttons keep thin lines, as on other desktops.
- **Why no outlines?** Lines around every card, button and field made the pages busy. Tones separate them with less noise.
- **Why an inspector drawer instead of cramming columns into rows?** Keeps task rows scannable (name, progress, speed, primary action) while exposing slot counts, active proxy, file path, and stream URL on demand.
- **Why an account list next to a file tree?** The question on that page is which account holds a file or has room for one, so both answers stay visible at once.
- **Why always-visible scroll bars?** Several pages hold more than fits. A bar that only appears on hover hid that.
- **Why confirm only some actions?** Anything that deletes, publishes or shares a session asks first and names what it affects. Emptying a whole account needs its address typed in.
- **Why does every control change on hover?** It shows what can be clicked before clicking it. Fills shift by a fixed step in the direction that keeps their text at 4.5:1 or better, in both themes and all accents. A test hovers every control and fails if one stays the same.
