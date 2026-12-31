# Reka UI Primitive Selection (reference)

> Installed in Gosslan: `reka-ui@2.11.0` (verify with `node -p "require('./node_modules/reka-ui/package.json').version"`). Docs may be newer; check exports and release notes before using a symbol.

## Official starting points

- Getting started (Popover tutorial): https://reka-ui.com/docs/overview/getting-started
- Accessibility: https://reka-ui.com/docs/overview/accessibility
- Styling (unstyled, classes, `data-state`, teleport): https://reka-ui.com/docs/guides/styling
- Composition (`asChild`, wrapper extension): https://reka-ui.com/docs/guides/composition
- Controlled vs uncontrolled: https://reka-ui.com/docs/guides/controlled-state
- LLM-friendly index: https://reka-ui.com/llms.txt
- WAI-ARIA APG patterns: https://www.w3.org/WAI/ARIA/apg/patterns/

## Dialog / AlertDialog

- Reka components: `DialogRoot`, `DialogTrigger`, `DialogPortal`, `DialogOverlay`, `DialogContent`, `DialogTitle`, `DialogDescription`, `DialogClose`; AlertDialog equivalents.
- Gosslan: use `BaseModal` (Dialog) and `ConfirmDialog` (confirmation). `BaseModal` handles portal, focus return, Esc/back-layer, scroll area, footer, safe top, z-index 65 and title fallback.
- Required: accessible title (`DialogTitle`, `sr-only` if needed); focus trap/return; outside/Esc behavior; do not introduce a second `role=dialog` shell or use raw AlertDialog alongside ConfirmDialog.
- Nested dialog: ensure the inner layer gets focus/layer ordering; verify Escape only closes the intended layer. Test with real keyboard and the existing overlay probes.

## DropdownMenu / ContextMenu / Menubar

- `DropdownMenuRoot/Trigger/Portal/Content/Item/Group/Separator`, `ContextMenu*`, etc. exist in 2.11.
- Gosslan's `ContextMenu.vue` uses `DropdownMenuRoot` positioned from a virtual point; business menus use the dropdown wrappers. Reuse these patterns; do not build another hand-written menu.
- When nested inside `Dialog` or a search/dropdown context, existing precedent uses `:modal="false"` so focus can reach the parent input. Do not blindly set `modal=false` on modal dialogs.
- Verify trigger/portal, z-index (menus/popovers up to 80), roving focus, Esc/outside-click, group semantics, disabled items, and focus return.

## Popover / HoverCard

- `PopoverRoot/Trigger/Portal/Content/Anchor/Close`, `HoverCardRoot/Trigger/Portal/Content`.
- Use Popover for click-triggered rich anchored content/pickers; HoverCard for non-essential hover previews.
- Use floating-ui positioning (`side`, `align`, `sideOffset`, `collisionPadding`) and `PopoverPortal`; `hide-when-detached` is used in `MessageReceipt.vue`/`MemberCardPopover.vue` where appropriate.
- Existing examples: `EmojiPicker`/composer (`MessageComposer.vue`), reaction picker (`MessageItem.vue`), rosters. Avoid nested popover inside a popover without a clear layer/focus design.
- Verify trigger type/ARIA, focus behavior, outside click, Escape ordering, collision/overflow at window edges, touch handling, and no horizontal clipping.

## Select / Combobox

- `SelectRoot/Trigger/Portal/Content/Viewport/Item/ItemText/ItemIndicator/Value`; `ComboboxRoot/Anchor/Trigger/Portal/Content/Input/Viewport/Empty/Item/ItemIndicator`.
- Use **Select** for finite options where a search box is not needed; use **Combobox** for type-to-filter / searchable single or multi-select (e.g. member picker). There is no `CommandRoot` in 2.11; do not assume a command-palette primitive.
- **Values:** never use empty string/null as an item value. `ComboboxItem` explicitly throws for `value === ""` (verified in installed source); this repo has also hit empty-value behavior with `SelectItem` (see `docs/architecture/open-source-replacement-matrix.md`). Use non-empty sentinels for Auto/None and map on emit; add tests.
- **Combobox trigger defaults:** `ComboboxTrigger.vue` sets `tabindex="-1"` and English `aria-label="Show popup"`. Override with a real accessible label and keyboard-reachable trigger where needed; don't assume defaults are localized/desired.
- Controlled: bind model value from parent state and handle `update:modelValue`; keep `open` controlled if close-on-select/external changes matter. Verify `displayValue`/input text after selection.
- Empty/loading/no-match: use `ComboboxEmpty` or a live status outside option roles; no fake options; handle data not loaded vs truly empty (existing Board warning: empty members while groups are not loaded).
- Keyboard: ↓/↑/Home/End, Enter select, Esc close only picker, Tab close; verify IME composition does not submit/select prematurely. Test with real keyboard and AX tree (roles/expanded/selected/activedescendant).

## Switch / RadioGroup / Slider / Checkbox

- Switch: `SwitchRoot/SwitchThumb`; Gosslan `SettingsToggle.vue` adds required label/pending styling. Model value/update semantics are Vue (`modelValue`, `update:modelValue`). Don't port Radix React props.
- RadioGroup: `SegmentedControl.vue` is the repo pattern for 2–7 option sets (roving focus/direction keys handled by Reka).
- Slider: `SliderRoot/Track/Range/Thumb`; existing `ChatStyleSection.vue` handles font-size slider. Preserve `aria-valuetext`, step, keyboard arrows/Home/End, disabled state.
- Do not add a primitive just because it exists; use native text/textarea where the app already treats it as a basic input, and keep business editors (mention/code/markdown) under their existing contracts.

## Toast / Tooltip / FocusScope / Presence

- Toast: `ToastProvider/Viewport/Root/Title/Close` + `toastManager`/`ToastHud`; no duplicate providers, no global Esc handler that swallows other layers. Verify dedupe/limit/duration and keyboard focus behavior.
- Tooltip: only for icon-only action hints/rich supplemental info when introduced; native `title` remains the truncation/platform fallback. No hover on touch; don't hide essential info in a tooltip. Use `TooltipProvider/Root/Trigger/Content` and verify delay, collision, focus.
- FocusScope: `loop`/`trapped`/auto-focus and close-auto-focus used in `BaseModal`/`ImageLightbox`; do not add a second manual trap. Verify focus return to the opener after unmount.
- Presence/animations: style with `data-state`/shared classes; keep the animation on the element Reka observes; do not inject runtime `<style>` (CSP `style-src 'self'`).

## Tabs / Accordion / Collapsible / ToggleGroup / Checkbox / Command

- Available in 2.11 when a real need appears; follow docs. No current broad Tabs/Accordion usage in app; do not introduce speculatively.
- No `CommandRoot` in 2.11; for command/search UI use existing business search or Combobox/Listbox; adding `cmdk`-style dependency needs explicit evidence/approval.
