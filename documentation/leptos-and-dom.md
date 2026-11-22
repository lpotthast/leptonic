# Leptos and DOM Rules

Rules for any code that runs in Leptos and the browser: hooks, atoms and their helpers. Each comes from a bug we
had; more pitfalls in `lessons.md`.

## Global State and SSR

Page-wide state (the visible overlays stack, the focus scope tree, description elements, the prevent-scroll count,
...) lives in `thread_local!`s. That is only sound in the browser, where one page runs on one thread. On the server,
axum's work-stealing runtime interleaves requests on a thread and moves a request's render between threads at every
`.await` (Suspense, streaming), so a thread-local reached while rendering mixes requests and loses state.

- Touch thread-locals (and `static` atomics or locks) only from client-only code: `Effect`s, event handlers,
  `request_animation_frame`/timeouts, or code behind `#[cfg(not(feature = "ssr"))]`. Component and hook bodies and
  `on_cleanup` run on the server: from there, only release what an effect acquired (tracked in a `StoredValue`, which
  stays empty on the server).
- Per-request state goes into the reactive owner: `provide_context` at a root, or Leptos' shared context (as `use_id`
  does for ids).
- Local storage is thread-bound: `StoredValue::new_local(..)` wraps even an empty value in a `SendWrapper`, whose drop
  on another SSR worker panics, and so does an `Effect` whose owner is dropped on another thread. Gate local storage
  to client-only code, or use `StoredValue<Option<SendWrapper<DomType>>>` with ordinary storage and wrap only DOM
  values acquired in the browser.
- No effect runs on the server (reactive_graph's `effects` feature is off there): `Effect`, `RenderEffect` and
  `ImmediateEffect::new`/`new_scoped` do nothing. A value the server renders from must not be filled by one: compute
  it at creation, derive it, or keep it with `ImmediateEffect::new_isomorphic` (disposed in `on_cleanup`). A table's
  column signals filled by `new_scoped` left the server without columns: no checkbox cells, no row headers, a
  hydration panic. Native tests enable `effects`, so only the browser's hydration tests show this.
- Immutable caches whose content doesn't depend on the request (syntax sets, ICU4X data) may be global.
- JavaScript calls (`js_sys::Date::now()`, ...) panic outside WebAssembly, also in native unit tests: gate them on
  `target_arch = "wasm32"`, not on `not(feature = "ssr")`.

## Hydration

Server and client must derive the same initial state and attributes while rendering:

- The first client attribute value must match the server's: hydration may cache it without writing to the DOM.
  Element capture runs during hydration, so a preceding slot can already be captured when its control hydrates:
  publish optional slot references through an `Effect` after hydration (`utils::slot_id::use_slot`), `None` initially
  on both sides.
- Ids come from `use_id` (`hooks-implementation.md`, "Element Ids"), never from random values.
- Compute defaults while rendering, deterministically: `HashSet` iteration order differs between the server and the
  client (std's seeded hasher), so "the first default key" is the first given or the smallest; a default decided in a
  client `Effect` (a disabled first tab skipped) renders different server HTML.
- Platform checks (`is_ios()`, ...) are `false` on the server, and hydration keeps the server's attributes: decide
  platform-dependent attributes reactively after hydration (`use_platform_check`), never once at hook creation.
- "The last item to register" is not hydration-safe (`For` hydrates each row before the next registers; the server
  registers all first): pass such facts as props (`Breadcrumb`'s `is_current`).

## Effect Read Order

An effect reading several memos must read upstream ones before memos derived from them (a collection before its
filtered memo). reactive_graph 0.2 checks an effect's sources in read order, with the effect as observer: a memo that
recomputes while a downstream memo is being checked doesn't mark the effect dirty, and when the effect checks it
itself, it is already clean. If the downstream memo came out unchanged, the effect doesn't run, although an upstream
value it reads changed (Leptos issue draft `a-effect-skips-run`, `PLAN.md`). App values often reach a hook through
memos (a value and a collection derived from one app memo), so this applies to every reconciling effect.

So: read the app's inputs (bindings, collections, signals passed in) first, then the hook's own memos; read every
source up front rather than only in some branches. When one input is an app memo and another a derived signal of the
same upstream memo, no order helps: read the inputs through hook-local memos, so the effect isn't a direct subscriber
of an app memo (the skip only spares direct subscribers).

Render effects check their sources the same way: an attribute or a `data_flags` group reading a memo and a value
derived from the memo's own upstream can keep a stale text (a range calendar cell's `data-selection-start` from the
dates and `data-selected` from its flags memo, at one position after paging). Feed one group from one memo.

**Reference**: `use_combobox_state`'s reconciliation effect; browser case `value_and_items_derived_from_one_signal`
(`tests/ui_tests/test_combobox.rs`).

## Effect Timing

Leptos `Effect`s run after a `MutationObserver`'s callback (React's layout effects run before it), and render effects
run before `Effect::new` (React commits attributes before `useEffect`), so a ported effect may observe a different DOM
than upstream's. Check the order when porting layout effects (a modal's `aria_hide_outside` made overlays opened from
inside it inert before they registered: `keep_visible` reveals them again).

Synchronous guards don't port to effects: react-aria's `ScrollView` ignores the content size changes its own size
update causes with a flag (`isUpdatingSize`), which works because `flushSync` lays out while the flag holds. In
Leptos those passes run later (microtasks, the next frame's resize observer callbacks), when the flag is cleared; a
feedback loop between them (a scrollbar appearing and disappearing) then never yields to the browser and the page
freezes. Bound such an update by its number of passes instead (`use_scroll_view`).

## State Corrections

A value that must follow another (a calendar's visible range realigned to a new visible duration) is corrected
synchronously: derived, or set by an `ImmediateEffect::new_scoped` inside the cause's `set`. An `Effect` corrects it
a turn later, after views rendered the stale state (each grid of a 12-month calendar paged once more after mounting,
~56k allocations, and readers saw the old range meanwhile). Write the correction silently (`update_untracked`) only
when every reader of the corrected value also reads its cause: they run once, after the correction, and views the
cause removes don't update first (`use_calendar_state.rs`, `realign_for_duration`); otherwise notify. Find it:
`Effect::new`/`Effect::watch` whose body only sets a signal from what it tracks.

An `ImmediateEffect` runs wherever a source changes, also inside another computation: it reads memos with `get`/`with`
(computing them in its first run), never only `track()`. A memo only tracked is first computed later by some other
reader, and that first computation "changes" it and runs the effect there; `use_number_field_state`'s text effect then
wrote the text while `number_value` held the text's read guard (its parser computing the formatting memo) and waited
for it forever.

Setters called on every event notify only on a change (`if s.get_untracked() != v { s.set(v) }`, as
`SelectionManager::set_focused`): `set` always notifies, and readers no memo shields rerun per call (a calendar's
`set_focused(true)` on every press doubled its focus effect's runs). Find it: `.set(` in state methods and handlers
without an equality check, on signals effects read directly.

`ImmediateEffect::new`/`new_scoped` do nothing without reactive_graph's `effects` feature, which servers don't enable:
a value the view renders from (a signal an effect keeps in step, replacing a memo) needs
`ImmediateEffect::new_isomorphic` (disposed in `on_cleanup`), or the server renders the initial value. The table's
columns stayed empty on the server: no selection checkbox cells, row headers rendered as `gridcell`, hydration failed.

Such a signal notifies its readers while the change is still being marked, earlier than a memo chain would, so a view
reading it can re-render before its parent's `For` (still reading the memos) removes it: a leaving column header
switched its content (one more DOM node created and removed), and the grid's `tabindex` ran in another order against
`use_has_tabbable_child`'s effect. Readers of an item that can leave keep their last value while it is gone
(`Memo::new(|previous| lookup().or_else(|| previous.cloned()))`), and single readers that gain nothing keep their memo.

## Derived Values

`Signal::derive` recomputes on every read and notifies on every upstream change. A derived value that several readers
read, that allocates (clones a set, builds a formatter, parses), or that feeds effects is a `Memo`: it computes once
per change and notifies only when its value changed. Objects expensive to build (ICU4X formatters, collators, plural
rules) are built once per locale (`utils::recent_cache::RecentCache`), not per read.

## Blur After Disposal

Removing a focused element (a dismiss button removing its chip, a clear button hiding itself) makes the browser fire
`blur`/`focusout` on it while Leptos unmounts it, after its owner and the callbacks and signals it owned were
disposed. Blur and focus-out paths therefore run callbacks with `try_run` and read signals with `try_get_untracked`.
Native drag events are the other exception: Chromium keeps sending `drag`/`dragend` to a removed drag source, so
`use_drag`'s handlers use `try_*` accessors too and guard against ending twice. Other events can't reach a removed
element and keep `run`.

Deferred callbacks (timeouts, animation frames, global listeners) check `utils::owner_alive::OwnerAlive` before
touching the owner's signals, and may hold another owner's reactive values only while that owner provably lives (the
item registry keeps every live registration per key, removed by its own cleanup). Getters of a disposed `NodeRef`
treat it as having no element.

## Ownership and Cleanup

- **Reactive storage never holds its own owner strongly**: a `StoredValue` or signal is an arena item of the owner
  current at its creation, so an `Owner` stored in it (directly or in a struct) is a cycle. An owner that is only
  dropped (a `<For>` row's, not cleaned up by an ancestor) is then never freed, and its effects keep running. Store
  `owner.downgrade()` (`WeakOwner`) and upgrade it when needed (`collections/item_elements.rs`). Find it:
  `Owner::current()` or an `Owner` field in a value put into a `StoredValue`, signal or context.
- **Shared work created lazily runs under the shared owner**: when the first item creates the collection's focus
  effect, it creates it under the collection's owner (kept weakly when the shared state was created), never under the
  owner current then, the item's, which would dispose it with the item.
- **`on_cleanup` registers on the current owner**: code that subscribes and unsubscribes per call
  (`KeyedTriggers::track`, a listener) must run under its subscriber's owner. Under an attribute probe (`probe_sources`
  swaps the observer, not the owner) or in a helper called from another owner, the cleanup lands on that owner, and
  every call's subscription lingers until it goes. Subscribe once per item (`KeyedTriggers::subscribe`,
  `SelectionSubscription`) or track inside a memo or effect. Find it: `on_cleanup` or `.track(` in closures passed to
  `signal_attr`, `data_flags`, `when_true` or `probe_sources`, and in methods readers call per read.
- **A registry many readers track notifies per key**, not through one global trigger (`performance.md`, R6).

## Focus Events, Untracked Reads and Callbacks in Handlers

- React's `onFocus`/`onBlur` bubble: they are `focusin`/`focusout`. A ported handler that must see focus moving to or
  within descendants (a grid list row whose child is clicked) listens on `focusin`/`focusout`; `ev::focus`/`ev::blur`
  fit only where upstream acts on `target == currentTarget` anyway.
- Event handlers read signals with `get_untracked`/`with_untracked` (a tracked read outside a reactive context makes
  Leptos warn, which fails the browser tests' page health); app callbacks called from event paths
  (`get_drop_operation`) run in `untrack`, as react-aria's never subscribe.
- User callbacks never run while the hook's own state is borrowed (`StoredValue::update_value`, a held lock): a
  callback may call back into the hook and would panic. Take what it needs, release, then call it.
- DOM queries go through the shadow-aware helpers of `utils::shadow_dom` (`get_event_target`, `get_active_element`,
  `node_contains`), as react-aria's `getEventTarget`/`getActiveElement`/`nodeContains`, never
  `document.active_element()`, `Node::contains` or a raw `e.target()`.
- A feature group the caller didn't ask for costs nothing: `long_press: None` sets up no listeners, Effects or
  `use_description`; empty event handlers attach no DOM listener.

## Nested Event Dispatch

Leptos' `on:` attributes and `leptos_use::use_event_listener` wrap handlers in wasm-bindgen `FnMut` closures, which
can't be re-entered: a handler that synchronously dispatches an event back to itself (`element.focus()` inside a
`focusin` handler) throws "closure invoked recursively or after being dropped". Leptos event delegation is off, so
every `on:` handler is such a closure.

Hook props therefore attach through `EventHandler::into_on` (`OnEvent`), a native `Fn` listener installed through
`utils::event_listeners`: re-entrant, so the hook's own guards apply (a press callback calling `element.click()` must
reach `use_press`'s re-entry guard). It runs callbacks in the captured owner, removes its listener when unmounted and
attaches nothing for empty handlers. Where a path still uses an `FnMut` listener, move recursive dispatch out of the
handler with `queue_microtask` and say why in a comment.

**Reference**: `use_selectable_collection` (`on_focusin`), `FocusScope` (focus containment)

## Dynamic Event Listeners

Listeners that come and go with an interaction (on the document between pointer down and up; react-aria's
`useGlobalListeners`) are `utils::event_listeners::Listener`s: `listen_to(&target, ev::pointerup, capture, handler)`
adds one, dropping it removes it. Keep them in the interaction's state, so that ending the interaction removes them.
A `Listener` registers nothing with the reactive owner (cleanups don't pile up until unmount) and its handler is
re-entrant. Attach them to the event target's owner document (`EventTargetExt::get_owner_document`, for iframes and
shadow DOM), not the global one. Listeners living as long as the hook use `leptos_use::use_event_listener`.

```rust
struct DragState {
    pointer_id: i32,
    _listeners: Vec<Listener>, // removed when the state is dropped
}
let state = StoredValue::new_local(None::<DragState>);
let handle_pointer_down = move |e: PointerEvent| {
    let Some(doc) = e.expect_current_target().get_owner_document() else { return };
    state.set_value(Some(DragState {
        pointer_id: e.pointer_id(),
        _listeners: vec![
            listen_to(&doc, ev::pointermove, false, on_pointer_move),
            listen_to(&doc, ev::pointerup, false, on_pointer_up), // sets the state to `None`
        ],
    }));
};
```

**Reference**: `use_press`, `use_move`, `use_slider_thumb`

## Resize Observers

The browser delivers `ResizeObserver` observations in passes, each deeper in the DOM than the last. Work in a callback
that resizes an element not deeper than an observed one (repositioning a portaled overlay; a measured size the
overlay is styled with) can't be delivered in that pass: the browser fires "ResizeObserver loop completed with
undelivered notifications" as an uncaught `error` (failing page health, and visible in apps' error monitoring). An
Effect notified from the callback runs in a microtask, still inside the delivery. Such work goes to the next
animation frame, coalesced, with `utils::next_frame::NextFrame` (cancelled on cleanup); starting to observe an element
from inside a delivery is deferred the same way. Work that follows from opening or a changed input stays immediate.

**Reference**: `use_overlay_position`, `Popover` (`--trigger-width`), `use_virtualizer_item` (observing new rows)

## Classes and Styles

Styling props use the `leptos-classes` (`Classes`) and `leptos-styles` (`Styles`) crates. `Styles` takes typed
declarations only (`WidthProperty.declare(..)`, typed custom properties through `css_custom_property!`); properties
leptos-css doesn't cover yet (`position`, `transform`, `display`, ...) go through the explicit `*_unchecked` methods,
values computed at runtime through the non-panicking helpers in `utils/styles.rs` (`css::computed_pct`,
`computed_px`, `computed_size`).

- **One writer of `class`:** never `class=classes` together with `class:foo=` on one element; use
  `Classes::add_reactive`.
- **One writer of `style`:** a reactive `Styles` rewrites the whole `style` attribute whenever one of its reactive
  parts changes, so a property set on the element directly (`style.set_property`) is gone after the next change of
  any other part (a popover's hide-until-placed styles were wiped as soon as its `--trigger-width` arrived). Hooks
  return such styles (`PropsWithStyles`, `UseEnterAnimationReturn::styles`) for the atom to merge into its `Styles`;
  a hook writes the style directly only for values its returned `Styles` hold as well (`use_overlay_position`).
- **`style=styles` owns the `style` attribute:** the server merges `style:prop=` into the same attribute, but
  hydration (and every reactive change) writes the `Styles` string whole, so a `style:` directive (or `style=`,
  `attr:style`) on the same element is lost, even with static `Styles`. On atoms, pass `styles=`, never `style:`
  (verified in the browser, 2026-10-16).

## Content Security Policy

Apps may send a strict Content Security Policy: scripts only with a nonce and without `'unsafe-eval'`, and style sheets
only from files (`style-src 'self'`). Leptonic works under such a policy, which must still allow two things:

- **`'wasm-unsafe-eval'`** in `script-src`, because the browser compiles the app's wasm module.
- **`style-src-attr 'unsafe-inline'`**, because hooks and atoms set `style` attributes: the ones that `Styles` writes,
  those that the server renders (`use_press`' `touch-action`, visually hidden elements), and those that leptonic sets
  with `set_attribute("style", ..)` (the live announcer, `use_description`'s hidden descriptions). A style set through
  CSSOM (`element.style().set_property(..)`) needs nothing.

Code follows these rules:

- **No JavaScript from strings:** no `js_sys::Function::new_*`, `eval` or string timers (js-sys' feature
  `unsafe-eval`, which leptonic doesn't enable). A wrapper that needs the `this` of its call is a `Proxy` whose
  `apply` trap is a Rust closure (`utils/prototype_focus.rs`).
- **No `<style>` or `<script>` elements:** a rule for many elements goes into a constructed style sheet
  (`document.adoptedStyleSheets`, as `use_prevent_scroll` does on iOS), a style of one element into its `style`.
