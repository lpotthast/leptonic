//! Replacing `HTMLElement.prototype.focus` of a window with a wrapper, as react-aria does in
//! `useFocusVisible` (programmatic focus doesn't change the modality) and `usePreventScroll`
//! (focus on iOS doesn't scroll the page).
//!
//! The wrapper is a `Proxy` of the original method whose `apply` trap is a Rust closure, so that
//! it receives the `this` of the call, which a wasm-bindgen `Closure` doesn't receive. react-aria
//! writes the wrapper as a JavaScript function. Building one from Rust would need `new Function`,
//! which a Content Security Policy without `'unsafe-eval'` refuses.
//!
//! Several overrides can be installed at once, each wrapping the one before, and they can be
//! removed in any order. A removed override's wrapper forwards every call to the method that it
//! wrapped, so an override installed on top of it, or a library that kept a reference to it,
//! keeps working.

use js_sys::{Array, Function, Object, Proxy, Reflect};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};

/// The `apply` trap of a wrapper: called with the wrapped method, the `this` of the call and its
/// arguments, it returns the call's result or throws its error.
///
/// A `Fn`, not an `FnMut`, because the trap is re-entered when a focus listener focuses another
/// element ("Nested Event Dispatch", `documentation/leptos-and-dom.md`).
pub(crate) type FocusTrap = Closure<dyn Fn(Function, JsValue, Array) -> Result<JsValue, JsValue>>;

/// An installed wrapper of `HTMLElement.prototype.focus`. Dropping it removes the wrapper.
pub(crate) struct FocusOverride {
    prototype: Object,
    /// The method that the wrapper wraps: the original one, or another override's wrapper.
    wrapped: Function,
    wrapper: JsValue,
    /// The `Proxy`'s handler, which holds the trap while the override is installed.
    handler: Object,
    /// Called by the wrapper. Dropped only after the handler no longer holds it.
    _trap: FocusTrap,
}

impl FocusOverride {
    /// Replaces `HTMLElement.prototype.focus` of `window` with a wrapper whose calls go through
    /// `trap`. `None` when the window has no such method or the prototype refuses the definition.
    pub(crate) fn install(window: &web_sys::Window, trap: FocusTrap) -> Option<Self> {
        let (prototype, wrapped) = prototype_and_focus(window)?;
        let handler = Object::new();
        let _ = Reflect::set(&handler, &"apply".into(), trap.as_ref());
        let wrapper: JsValue = Proxy::new(&wrapped, &handler).into();
        define_focus(&prototype, &wrapper).then_some(Self {
            prototype,
            wrapped,
            wrapper,
            handler,
            _trap: trap,
        })
    }
}

impl Drop for FocusOverride {
    fn drop(&mut self) {
        // Only while the wrapper is still the prototype's `focus`: an override installed later
        // wraps this wrapper, and writing the wrapped method back would remove that override.
        let is_installed =
            Reflect::get(&self.prototype, &"focus".into()).is_ok_and(|focus| focus == self.wrapper);
        if is_installed {
            define_focus(&self.prototype, &self.wrapped);
        }
        // A `Proxy` without an `apply` trap calls its target, so a remaining reference to the
        // wrapper calls the wrapped method instead of the dropped trap, which would throw.
        let _ = Reflect::delete_property(&self.handler, &"apply".into());
    }
}

/// `HTMLElement.prototype` of `window` and its current `focus` method, `None` when either is
/// missing.
fn prototype_and_focus(window: &web_sys::Window) -> Option<(Object, Function)> {
    // Checked with `is_object`, not `dyn_into`: the prototype of an iframe's window is no
    // `instanceof Object` of this window.
    let prototype: Object = Reflect::get(window, &"HTMLElement".into())
        .and_then(|ctor| Reflect::get(&ctor, &"prototype".into()))
        .ok()
        .filter(JsValue::is_object)?
        .unchecked_into();
    let focus = Reflect::get(&prototype, &"focus".into())
        .ok()?
        .dyn_into()
        .ok()?;
    Some((prototype, focus))
}

/// Defines `prototype.focus` as a configurable, writable data property holding `value`, with
/// `Reflect.defineProperty` (not an assignment), so that it works even when `focus` is an
/// accessor without a setter. Returns whether the definition succeeded.
fn define_focus(prototype: &Object, value: &JsValue) -> bool {
    let descriptor = Object::new();
    let _ = Reflect::set(&descriptor, &"configurable".into(), &JsValue::TRUE);
    let _ = Reflect::set(&descriptor, &"writable".into(), &JsValue::TRUE);
    let _ = Reflect::set(&descriptor, &"value".into(), value);
    Reflect::define_property(prototype, &"focus".into(), &descriptor).unwrap_or(false)
}
