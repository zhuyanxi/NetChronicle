# Modern Web Guidance applied

The `/modern-web-guidance` catalog was retrieved at the start of this task (snapshot: 2026-12-15,
59 guides). The console was designed against the applied guides below; quotes are verbatim from the
guide text. Guides that did not map to a concrete decision in this app (view transitions, scroll-driven
animations, anchor positioning, custom selects, popovers, content-visibility, etc.) were deliberately
not applied and are not claimed.

## Structure, semantics and accessibility

### accessibility
Landmarks (`header`, `nav`, `main`, `aside`, `footer`), a skip link, one `<h1>` per page, `:focus-visible`
rings, labelled controls, table headers/scopes, one polite status announcer, and SVG charts/graphs with
`role="img"`, `<title>`/`<desc>` plus data-table alternatives; the mobile drawer moves focus in, traps it
and returns it to the menu button.

> "**Do apply `role="img"` to the `<svg>` element for non-decorative SVGs:** This is so that they are globally exposed as images. (4.1.2 Name, Role, Value (Level A))"

> "Provide semantic data tables as accessible alternatives for charts and other complex visualizations. (1.1.1 Non-text Content (Level A))"

### html
Semantic elements over generic containers: `<dialog>` for the mobile navigation, `<details>/<summary>`
for the theme menu and sample payload, `<button>` for actions vs `<a>` for navigation, real tables with
captions and `scope`, `<time>`-style UTC labels, and informative inline SVG with accessible names.

> "**DO** use `<dialog>` for modal overlays (requires JS `.showModal()`) to automatically trap focus, dim backgrounds, and support dismissing via `Esc`."

> "**DO** use `<details>` and `<summary>` for a native disclosure pattern without JS."

### dialog
The mobile navigation is a native `<dialog>` opened with `showModal()`; no hand-written `role="dialog"`,
`aria-modal`, focus trap, `inert` toggling or custom Escape handler is added. `Escape`, focus containment,
top layer and focus return come from the browser.

> "The browser provides: inert page, focus containment, top layer, `::backdrop`, `Esc` and back-gesture dismissal, and focus return to the invoker."

> "**DON'T** add `role="dialog"`, `aria-modal`, a focus trap, `inert` toggling or an `Esc` handler."

### light-dismiss-a-dialog
The drawer declares `closedby="any"`, and `public/app.js` keeps an outside-click fallback for browsers
that do not support `closedby` yet (bounding-rect test on the dialog element).

> "**MANDATORY**: Use `closedby="any"` to enable light-dismiss declaratively."

> "**MANDATORY**: For browsers that do not yet support `closedby`, you **must** implement a fallback for light-dismiss by checking if a click occurred outside the dialog content's boundaries using the following script:"

### prevent-page-scroll-under-modal-dialog
`overscroll-behavior: contain` is set on the dialog and its `::backdrop`; the backdrop is a scroll
container (`overflow: hidden`); neither `<html>` nor `<body>` is locked with `overflow: hidden` or
`position: fixed` when the drawer opens.

> "**MANDATORY**: Set `overscroll-behavior: contain` on the `<dialog>` element itself (using the `dialog:modal` selector) and the `dialog::backdrop`."

> "**DO NOT** apply `overflow: hidden` or `position: fixed` to `<html>` or `<body>` to lock background scrolling when a dialog opens."

### navigation-drawer
Below 960 px the sidebar becomes a modal navigation drawer: a `<dialog>` opened with `showModal()`, an
`aria-label`, an `autofocus` close button, a labelled nav, Escape/backdrop dismissal, links that close
the drawer before navigating, and focus returned to the menu trigger on close.

> "**Only ever a drawer**: use a `<dialog>` element opened with `showModal()`. The browser makes the rest of the page inert, exposes the drawer as a modal dialog to assistive technologies, handles Escape, and restores focus on close."

> "The trigger button lives in the page content. The drawer's close button has an `autofocus` attribute so that this control receives focus when the drawer is opened."

### responsive-table
Every data table sits in a `.table-region` that is a keyboard-focusable `role="region"` with a distinct
accessible name (`aria-label`, e.g. "Nodes table" — the surrounding section keeps the heading name),
`tabindex="0"`, `overscroll-behavior: contain`, `scrollbar-gutter: stable`, a caption, `scope="col"` and
`scope="row"` headers, and `@container`-driven column hiding at narrow widths.

> "Add a `tabindex=\"0\"` attribute to the container, to ensure that people using only a keyboard can consistently scroll the table."

> "Give the wrapper a `role=\"region\"` attribute to communicate its purpose. Provide it with an accessible name using `aria-labelledby` (referencing the `id` attribute of an existing element that captions/names the table) or an `aria-label` attribute."

> "Use `@container` queries instead of `@media` queries. This allows the table to adapt based on its own width (e.g., when placed in a sidebar or a narrow dashboard widget) rather than the entire viewport."

### single-line-overflow
Long keys and paths use CSS ellipsis (`.cell-key`, `.cell-truncate`) with the full value in the DOM and a
`title`; text is never cut in JavaScript, and no value is hidden from find-in-page or screen readers.

> "Truncation is visual only. Screen readers announce the full text, find-in-page matches it, and copying copies it. This is why the string must never be cut in script."

## Forms

### forms
Labels are associated with every control, native constraints (`required`, `type`, `min`, `max`) are used,
validation feedback is deferred until blur/submit and cleared on input, the first invalid control keeps
native focus, and buttons are only marked busy/disabled *after* a valid submission to prevent double posts.

> "Validate on `blur` (if edited) to avoid premature warnings while typing, and reset error states on `input` as soon as the user fixes the value, and route the focus to the first error or summary on `submit`."

> "**DON'T** disable submit buttons to block validation; let users submit and highlight errors. However, **DO** disable the button *after* a valid submission is clicked to prevent double-posts."

### validate-input-after-interaction
Invalid styling uses `:user-invalid`/`:user-valid` (never `:invalid`), so required-empty fields are not
flagged on load; the ARIA bridge mirrors the state after blur/submit and clears it on input.

> "The `:user-invalid` pseudo-class allows you to defer the error state until the user has \"committed\" to a value (by modifying and blurring the field) or attempted to submit the form."

### accessible-error-announcement
A single visually-hidden polite `role="status"` announcer receives one coalesced message when native
validation blocks a submit; server/backend errors render as `role="alert"` inline panels and are never
per-message live regions. `aria-invalid` starts as `"false"`, becomes `"true"` on `:user-invalid`/submit,
and is reset to `"false"` on input once valid — all synced explicitly by the JS bridge.

> "Native `:user-invalid` does not automatically sync with ARIA attributes."

> "Don't make each error message a live region: a live region that is shown, rather than changed, isn't announced reliably."

### required-field-feedback
Required fields carry a visible `*` marker and the native `required` attribute; errors use a border shift
plus text/icon and per-field description (`aria-describedby`), not colour alone; `:user-invalid` is visual
only, fields start with `aria-invalid="false"` (preserving server-rendered `"true"`), and the JS bridge
derives the state from `:user-invalid` on blur and from the submit attempt's `invalid` event.

> "MANDATORY: Because `:user-invalid` is a visual state, you MUST provide a JavaScript bridge to sync `aria-invalid=\"true\"` dynamically for assistive technologies when a user blurs an invalid field or attempts submission, deriving it from `:user-invalid`, not `checkValidity()`, which is already false when a user tabs through an untouched field."

> "MANDATORY: Provide multiple indicators (border shift + helper text/icon) to avoid color-only state communication."

### style-parent-with-has
`.field:has(:user-invalid)` and `.field:has([aria-invalid="true"])` emphasise the field label while each
field keeps its own visible error text and `aria-describedby` wiring.

> "By combining `:has()` with `:user-invalid`, we can declaratively style any ancestor based on the validity state of a specific descendant."

> "Parent styling only adds emphasis: it doesn't say which field is wrong or why, so each field still needs its own visible error text."

## Colour, theme and motion

### dark-mode
A `<meta name="color-scheme" content="light dark">` and `:root { color-scheme: light dark }` tell the
browser the supported schemes before paint; token maps override under `prefers-color-scheme: dark` and
`[data-theme="dark"]`; `scrollbar-color` is never transitioned.

> "MANDATORY: To help prevent a \"flash of un-themed content\" (FOUC), place a `<meta>` tag in your `<head>` to ensure the browser knows which themes you support before it even starts rendering."

> "MANDATORY: Apply the `color-scheme` property to the `html` element or the `:root` pseudo-class."

> "Do NOT animate or transition `scrollbar-color`. A [WebKit bug](https://bugs.webkit.org/show_bug.cgi?id=311752) causes the scrollbar to flicker every time `scrollbar-color` changes."

### dark-mode-toggle
The base declaration stays `color-scheme: light dark`; System follows the OS with no cookie, Light/Dark
pin `data-theme` through a server-rendered cookie, and System removes the cookie. The theme works with
CSS alone (JS only closes the menu), and the menu always offers switching back to System.

> "**DO NOT** hardcode `color-scheme: light` or `color-scheme: dark` as the root default; the base declaration MUST stay `light dark`."

> "CSS MUST NOT depend on JS: if JS never runs, the `<meta>` stays `light dark` and the site follows the system preference — nothing breaks."

> "In all cases, the UI MUST support reverting or setting the color scheme to system."

### color
Text/surface and status tokens meet 4.5:1 (normal text) and 3:1 (large text/icons); status never relies on
colour alone (label + dot/badge shape, icon); `@media (forced-colors: active)` provides system colours for
dots, badges, graph/chart strokes and inputs.

> "Maintain 4.5:1 for normal text and 3:1 for large text (at least 24px, or at least 18.66px bold) or icons (WCAG 1.4.3 Contrast (Minimum) for text, WCAG 1.4.11 Non-text Contrast for icons)."

> "**Don't use color alone to indicate the presence of a user interface component or its state**: Use iconography and/or shape to help differentiate."

> "Define system color fallbacks for color tokens using `@media (forced-colors: active)`."

### motion
Reduced-motion rules target the live-dot pulse, dialog entrance and busy spinner specifically; motion is
limited to `opacity`/`transform`, and no global `animation-duration: 0.01ms` override is used.

> "**DO NOT** globally apply `animation-duration: 0.01ms;` as it can cause certain animations to become _more_ jarring."

> "Prefer to animate `opacity` and `transform` (including individual transform properties, e.g. `translate` instead of `left/right/top/bottom`) to ensure animations stay on the compositor thread."

## Layout, sizing and typography

### responsive-design
Layout uses `dvh` (`min-block-size: 100dvh`, `max-block-size: calc(100dvh - 2rem)`), `clamp()` for
viewport-relative padding/fluid type, and no `100vw`; tests assert no horizontal overflow down to 320 px.

> "Use dynamic viewport units (`dvh`, `dvw`) instead of `vh`/`vw` to prevent layout breakage when mobile browser UI elements (like address bars) appear or disappear."

> "**DO** combine viewport-relative and font-relative units in `clamp()` for font sizes that scale with the viewport size while ensuring they stay within a desired range."

### css-layout
Media queries handle global page layout/user preferences (sidebar ↔ drawer, reduced motion, forced
colours); container queries handle component context. The shell avoids `100vw` and reserves scrollbar
space with `scrollbar-gutter: stable` on the page, sidebar and scrollable table regions.

> "Query the size (or computed style) of an ancestor container rather than the viewport. Mental model: container queries = component context; media queries = global page layout and user preferences (`prefers-color-scheme`, `prefers-reduced-motion`)."

> "Don't use `100vw` for full-width layout — it ignores scrollbar width and causes horizontal overflow. Use `100%`, `100dvw`, or `100svw` instead."

> "Use `scrollbar-gutter: stable` to reserve space for scrollbars and prevent layout shifts when content grows."

### size-aware-styling
`.content`, `.card`, `.table-region`, `.graph-panel` and other components declare `container-type: inline-size`;
`@container (width < 34rem)` / `< 22rem` rules switch the stat grid from 4×1 to 2×2 to 1 column, and
table/form layouts adapt to their own width rather than the viewport.

> "MANDATORY: You must first tell the browser which element is the container to be measured."

### form-factor-adaptation
Controls are ≥ 24×24 px (most are 36 px+), `--tap` becomes 44 px on `(pointer: coarse)` touch screens,
layouts are verified down to 320 px with no clipping/overflow, and component layout uses container
queries so cards/tables adapt wherever they sit.

> "Make every control at least 24×24 CSS pixels (WCAG 2.5.8), and at least 44×44 on touch screens, where a fingertip is less precise than a mouse pointer (WCAG 2.5.5)."

> "Ensure text and controls are never clipped, squished to zero dimensions, or overflowing at any viewport width down to 320 CSS pixels (WCAG 1.4.10)."

> "Use container queries instead of viewport-width media queries for component layout, so a component adapts wherever it is placed."

### customize-scrollbar-color-and-thickness
Scrollable containers set `scrollbar-color` from tokens (thumb chosen for ≥ 3:1 against track and sidebar
background); legacy `::-webkit-scrollbar` rules with an 11 px thickness live after the base rule inside
`@supports not (scrollbar-color: auto)`; `scrollbar-width` is left at its default and scrollbar colour is
never transitioned.

> "MANDATORY: Use `scrollbar-color` and `scrollbar-width` on the scrollable container."

> "Choose a thumb color with a contrast ratio of at least 3:1 against the track color, and against the container's background where the track may be transparent, such as with macOS overlay scrollbars, so users can see the thumb and how far they've scrolled (WCAG 1.4.11 Non-text Contrast)."

> "Place legacy fallbacks after the base rule inside an `@supports not (scrollbar-color: auto)` block to prevent conflicts between standard properties and legacy WebKit selectors in browsers that support both natively."

### tabs
The graph-mode tabs and write-studio tabs are **navigation links** (`<a>` with `aria-current="page"`),
not WAI-ARIA tabs: they change the URL, are shareable, and keyboard behaviour is the browser's link Tab
order. The metrics metric-name chips are likewise links.

> "DO NOT use this or the WAI-ARIA tabs pattern for page navigation, even if it is intended to be presented as a tabbed interface."

### typography
UI text and headings use `rem`/`em`/`clamp()` with `text-wrap: balance`; the only `px` font sizes are
graph/chart labels inside fixed SVG viewBox coordinates. Buttons, badges, tabs and cards use
padding/min-block-size rather than fixed heights, and prose has a 1.55 line height with a constrained
`ch` measure.

> "**DON'T** use `px` for font-size. Prefer `rem` to honor the user's browser font-size preferences (root font size), or `em`/percentages for contextual sizing."

> "**DON'T** set a fixed `height` or `block-size` on elements that contain text, such as buttons, badges, tabs and cards."
