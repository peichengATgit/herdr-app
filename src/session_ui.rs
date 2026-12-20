//! GPUI selects one session for a whole window update, including child widgets.
use gpui::{App, WindowUpdateScope};
use std::{any::Any, rc::Rc, sync::Arc};

#[derive(Debug)]
struct Scope(Arc<crate::session::Session>);
struct ActiveTheme(Rc<crate::settings::Theme>);
impl gpui::Global for ActiveTheme {}

fn activate(cx: &mut App) {
    gpui_shell::set_pixel_scale(crate::settings::get().zoom);
    let theme = crate::settings::theme();
    if !cx
        .try_global::<ActiveTheme>()
        .is_some_and(|active| Rc::ptr_eq(&active.0, &theme))
    {
        crate::mods::apply_theme(cx);
        cx.set_global(ActiveTheme(theme));
    }
    crate::keys::activate(cx);
}

impl WindowUpdateScope for Scope {
    fn enter(&self, cx: &mut App) -> Box<dyn Any> {
        let guard = self.0.enter();
        activate(cx);
        Box::new(guard)
    }
    fn exit(&self, token: Box<dyn Any>, cx: &mut App) {
        drop(token);
        activate(cx);
    }
}

pub fn install(window: &mut gpui::Window) {
    window.set_update_scope(Rc::new(Scope(crate::session::current())));
}

pub fn observe_activation<T: 'static>(window: &mut gpui::Window, cx: &gpui::Context<T>) {
    cx.observe_window_activation(window, |_, window, _| {
        if window.is_window_active() {
            crate::settings::activate_input();
        }
    })
    .detach();
    if window.is_window_active() {
        crate::settings::activate_input();
    }
}
