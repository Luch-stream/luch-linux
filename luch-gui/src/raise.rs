//! Brings the open window to the front on Wayland. A window may not raise itself there; it can hand the compositor the
//! token of whoever asked for it (xdg-activation), which winit does only for a window it is creating.

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::{
    backend::{Backend, ObjectId},
    globals::{registry_queue_init, GlobalListContents},
    protocol::{wl_registry::WlRegistry, wl_surface::WlSurface},
    Connection, Dispatch, Proxy, QueueHandle,
};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

/// Whether the compositor was asked. `false` on X11, or without xdg-activation.
pub fn raise(window: &(impl HasWindowHandle + HasDisplayHandle), token: &str) -> bool {
    let (Ok(surface), Ok(display)) = (window.window_handle(), window.display_handle()) else {
        return false;
    };
    let (RawWindowHandle::Wayland(surface), RawDisplayHandle::Wayland(display)) =
        (surface.as_raw(), display.as_raw())
    else {
        return false;
    };
    // SAFETY: winit's own libwayland display, which lives as long as the window it is borrowed from.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    let Ok((globals, queue)) = registry_queue_init::<Quiet>(&connection) else {
        return false;
    };
    let Ok(activation) = globals.bind::<XdgActivationV1, _, _>(&queue.handle(), 1..=1, ()) else {
        return false;
    };
    // SAFETY: the window's wl_surface, alive on this display while the window is borrowed.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()) };
    let Ok(surface) = id.and_then(|id| WlSurface::from_id(&connection, id)) else {
        return false;
    };
    activation.activate(token.into(), &surface);
    activation.destroy();
    connection.flush().is_ok()
}

/// Nothing of what the compositor says on this queue matters.
struct Quiet;

impl Dispatch<WlRegistry, GlobalListContents> for Quiet {
    fn event(
        _: &mut Quiet,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Quiet>,
    ) {
    }
}

impl Dispatch<XdgActivationV1, ()> for Quiet {
    fn event(
        _: &mut Quiet,
        _: &XdgActivationV1,
        _: <XdgActivationV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Quiet>,
    ) {
    }
}
