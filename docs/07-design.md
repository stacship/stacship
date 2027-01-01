# Design

Clean, near-monochrome look in the style of the Reflex screenshot, with StacShip's own logo, copy and artwork. Used for the dashboard, landing page and docs.

| Token | Light | Dark | Use |
| --- | --- | --- | --- |
| Background (`page`) | `#fdfdfd` | `#121212` | Pages |
| Surface | `#f7f7f7` | `#191919` | Sidebar, top bar, muted chips, URL bars |
| Raised | `#ffffff` | `#212121` | Cards, inputs, menus, windows, secondary buttons |
| Border (`line`) | `#e6e6e6` | `#383838` | 1px lines on cards, inputs, tables |
| Ink | `#1c1c1c` | `#ededed` | Text |
| Muted | `#6b6b6b` | `#a3a3a3` | Second headline line, labels, help text |
| Accent | `#d4f51e` | the same | Primary buttons and very small touches |
| On accent | `#1c1c1c` | the same | Text on accent buttons |

- **Primary buttons use the accent** as their background, with `on-accent` text. Secondary buttons are `raised` with a border and ink text.
- **Logo:** a ship whose sails are a stack, dark on an accent tile, the same in light and dark. It's drawn twice, in `AppLogo.vue` and `app/public/favicon.svg`, so change both. The ship is never white on the accent, because it can't be seen.
- **Other accent use is very small:** active nav marker, a running-agent dot, a selected toggle, a chart highlight. No large accent areas.
- **Accent is never used for text**, or for icons on a page or card. All text is ink or muted.
- **Type:** Geist for text and Geist Mono for code, self-hosted. Large headlines with tight spacing, in two tones (ink, then muted).
- **Shape:** 8–12px corners, 1px borders, very soft shadows only on floating panels, generous space.
- **Tables:** thin row lines, right-aligned numbers, a muted second line under the main value. On a phone, less important columns go away or into that second line, so that buttons stay in view.
- **Project list:** a grid of cards, three in a row on a computer, two on a tablet and one on a phone. Each has the name, status, reference and date.
- **Top bar:** where you are, as team / project, each with a menu to switch. Then Connect, which shows the command for the app's folder. On the right are search, the command line and the account menu. It stays in view on a computer. On a phone, team and project get their own row, Connect is only on the Overview page, and the command line is in the account menu.
- **Dashboard pages:** the sidebar holds the team's pages, and inside a project that project's pages in the groups Data, Work and Access, each with an icon. A group can be closed, and then still shows the page you are on. Pages without a team have no sidebar. On a phone it is behind a Menu button. Each page has its own title, and one line about the whole page goes under the title, not into a card.
- **⌘K menu:** finds pages, tables, runs, approvals, projects and teams. It loads when someone opens it, not with every page. A new page belongs in `lib/navigation.ts`, which both the sidebar and the menu use.
- **Components:** our own first, in `components/`. For controls that are hard to build well, add one from shadcn-vue to `components/ui/` with `bunx --bun shadcn-vue@latest add <name>`. Never run its `init`, which rewrites our colors. Then replace its color names with ours: its `accent` is a hover background, and ours is lime. Delete the parts nobody uses. The command also raises `@vueuse/core` to 15. Set it back with `bun add @vueuse/core@^14.1.0`, the version Reka UI uses, or it ships twice.
- **Dropdowns:** `AppSelect` for choosing a value, in forms and filters, and `ui/dropdown-menu` for links and actions. Don't use the browser's own `<select>`. `AppSelect` doesn't work inside an `AppDialog` yet, because its list would open behind it.
- **Windows:** `AppDialog`. It has a cross, and Escape or a click outside closes it too. So never show something in one that can't be shown again, such as a new key.
- **Icons:** Lucide, 16px with a 1.75 stroke, in ink or muted, next to a label. Only the top bar and the cross of a window are just an icon, and each has an `aria-label`.
- **Motion:** 250ms or so with `ease-smooth` to open something, and faster to close it. Only where something appears, goes or makes room. It is off for people who ask for reduced motion.
- **Line figures:** the drawings on an empty project list and on the website of the hosted version come from `@lucasmarkes/hairline`, through `LineFigure.vue`. They are decoration only, so hidden from screen readers. Leave out figures that move by themselves or take keyboard focus.
- Success, warning and error have their own colors plus a label or icon, so the accent never has to mean status alone.
- **Light, dark and system:** people choose in the account menu. It is kept in the browser, and without a choice it follows the computer. Each color in `resources/css/app.css` has both values, as `light-dark(light, dark)`. So use the tokens, never `bg-white`, a hex value or Tailwind's `dark:`. A small script in `resources/views/app.html` sets the choice before the page shows, so it doesn't flash. Look at a new page in both.
