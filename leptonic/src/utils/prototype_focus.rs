//! Replacing `HTMLElement.prototype.focus` of a window with a wrapper, as react-aria does in
//! `useFocusVisible` (programmatic focus doesn't change the modality) and `usePreventScroll`
//! (focus on iOS doesn't scroll the page).
//!
//! The wrapper is a `Proxy` of the original method whose `apply` trap is a Rust closure, so that
//! it can receive `this`, which a closure can't. react-aria writes the wrapper as a JavaScript
//! function; building one from Rust would need `new Function`, which a Content Security Policy
//! without `'unsafe-eval'` refuses.

use js_sys::{Array, Function, Object, Proxy, Reflect};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};

/// The `apply` trap of a wrapper: called with the original method, the `this` of the call and its
/// arguments, it returns the call's result or throws its error.
///
/// A `Fn` (not `FnMut`), because the trap is re-entered: an element focused by the trap's call of
/// the original method can focus another element from one of its focus event listeners.
pub(crate) type FocusTrap = Closure<dyn Fn(Function, JsValue, Array) -> Result<JsValue, JsValue>>;

/// `HTMLElement.prototype` of `window` and its current `focus` method, `None` when either is
/// missing.
pub(crate) fn prototype_and_focus(window: &web_sys::Window) -> Option<(Object, Function)> {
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

/// A function that behaves as `original`, except that each call goes through `trap`. The trap
/// must outlive every use of the wrapper.
pub(crate) fn wrap_focus(original: &Function, trap: &FocusTrap) -> JsValue {
    let handler = Object::new();
    let _ = Reflect::set(&handler, &"apply".into(), trap.as_ref());
    Proxy::new(original, &handler).into()
}

/// Defines `prototype.focus` as a configurable, writable data property holding `value`, with
/// `Reflect.defineProperty` (not an assignment), so that it works even when `focus` is an
/// accessor without a setter. Returns whether the definition succeeded.
pub(crate) fn define_focus(prototype: &Object, value: &JsValue) -> bool {
    let descriptor = Object::new();
    let _ = Reflect::set(&descriptor, &"configurable".into(), &JsValue::TRUE);
    let _ = Reflect::set(&descriptor, &"writable".into(), &JsValue::TRUE);
    let _ = Reflect::set(&descriptor, &"value".into(), value);
    Reflect::define_property(prototype, &"focus".into(), &descriptor).unwrap_or(false)
}
