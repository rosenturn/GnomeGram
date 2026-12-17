use gtk::{gdk, glib, prelude::*};
use std::{cell::Cell, rc::Rc};

struct Zoom {
    picture: gtk::Picture,
    viewport: gtk::ScrolledWindow,
    factor: Cell<f64>,
    out: gtk::Button,
    fit: gtk::Button,
    enlarge: gtk::Button,
    anchor: Cell<Option<(f64, f64)>>,
}

impl Zoom {
    fn resize(&self, factor: f64) {
        self.resize_at(factor, None);
    }

    fn resize_at(&self, factor: f64, anchor: Option<(f64, f64)>) {
        let Some(image) = self.picture.paintable() else {
            return;
        };
        let (w, h) = (
            image.intrinsic_width() as f64,
            image.intrinsic_height() as f64,
        );
        let width = self.viewport.hadjustment().page_size();
        let height = self.viewport.vadjustment().page_size();
        if w <= 0. || h <= 0. || width <= 0. || height <= 0. {
            return;
        }
        let factor = factor.clamp(1., 8.);
        self.factor.set(factor);
        self.anchor.set(anchor);
        let scale = (width / w).min(height / h) * factor;
        self.picture
            .set_size_request((scale * w).floor() as i32, (scale * h).floor() as i32);
        self.viewport
            .set_cursor_from_name((factor > 1.).then_some("grab"));
        self.out.set_sensitive(factor > 1.);
        self.enlarge.set_sensitive(factor < 8.);
        self.fit.set_label(&format!("{:.0} %", factor * 100.));
    }
}

pub(super) fn install(panel: &gtk::Box, stage: &gtk::Overlay, picture: &gtk::Picture) {
    // Pan the viewport directly. The picture must never start a GTK drag-and-drop.
    picture.set_can_target(false);
    let viewport = gtk::ScrolledWindow::builder().child(picture).build();
    stage.set_child(Some(&viewport));
    let buttons = gtk::Box::builder()
        .halign(gtk::Align::Center)
        .css_classes(["linked"])
        .margin_top(6)
        .margin_bottom(12)
        .build();
    let out = super::viewer::action("zoom-out-symbolic", "Уменьшить (Ctrl+−)");
    let fit = gtk::Button::builder()
        .label("100 %")
        .tooltip_text("Вписать в окно (Ctrl+0)")
        .build();
    fit.update_property(&[gtk::accessible::Property::Label("Вписать в окно")]);
    let enlarge = super::viewer::action("zoom-in-symbolic", "Увеличить (Ctrl++)");
    for b in [&out, &enlarge] {
        b.remove_css_class("flat");
        b.remove_css_class("circular");
    }
    buttons.append(&out);
    buttons.append(&fit);
    buttons.append(&enlarge);
    panel.append(&buttons);
    let zoom = Rc::new(Zoom {
        picture: picture.clone(),
        viewport,
        out,
        fit,
        enlarge,
        factor: Cell::new(1.),
        anchor: Cell::new(None),
    });
    zoom.out.connect_clicked(glib::clone!(
        #[weak]
        zoom,
        move |_| zoom.resize(zoom.factor.get() / 1.5)
    ));
    zoom.fit.connect_clicked(glib::clone!(
        #[weak]
        zoom,
        move |_| zoom.resize(1.)
    ));
    zoom.enlarge.connect_clicked(glib::clone!(
        #[weak]
        zoom,
        move |_| zoom.resize(zoom.factor.get() * 1.5)
    ));
    picture.connect_paintable_notify(glib::clone!(
        #[weak]
        zoom,
        move |_| zoom.resize(zoom.factor.get())
    ));
    for adj in [zoom.viewport.hadjustment(), zoom.viewport.vadjustment()] {
        adj.connect_page_size_notify(glib::clone!(
            #[weak]
            zoom,
            move |_| zoom.resize(zoom.factor.get())
        ));
        let previous = Cell::new(0.);
        adj.connect_upper_notify(glib::clone!(
            #[weak]
            zoom,
            move |a| {
                let old = previous.replace(a.upper());
                let offset = zoom
                    .anchor
                    .get()
                    .map(|(x, y)| {
                        if a == &zoom.viewport.hadjustment() {
                            x
                        } else {
                            y
                        }
                    })
                    .unwrap_or(a.page_size() / 2.);
                let center = if old > 0. {
                    (a.value() + offset) / old
                } else {
                    0.5
                };
                a.set_value(center * a.upper() - offset);
            }
        ));
    }
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
    wheel.connect_scroll(glib::clone!(
        #[weak]
        zoom,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |controller, _, dy| {
            if controller.unit() != gdk::ScrollUnit::Wheel || dy == 0. {
                return glib::Propagation::Proceed;
            }
            let anchor = controller
                .current_event()
                .and_then(|e| e.position())
                .and_then(|(x, y)| {
                    let root = zoom.viewport.root()?.downcast::<gtk::Window>().ok()?;
                    let pt = root.compute_point(
                        &zoom.viewport,
                        &gtk::graphene::Point::new(x as f32, y as f32),
                    )?;
                    Some((pt.x() as f64, pt.y() as f64))
                });
            zoom.resize_at(zoom.factor.get() * 1.25f64.powf(-dy), anchor);
            glib::Propagation::Stop
        }
    ));
    stage.add_controller(wheel);
    let drag = gtk::GestureDrag::new();
    drag.set_button(gdk::BUTTON_PRIMARY);
    drag.set_propagation_phase(gtk::PropagationPhase::Capture);
    let start = Rc::new(Cell::new((0., 0.)));
    drag.connect_drag_begin(glib::clone!(
        #[weak]
        zoom,
        #[strong]
        start,
        move |_, _, _| {
            start.set((
                zoom.viewport.hadjustment().value(),
                zoom.viewport.vadjustment().value(),
            ));
        }
    ));
    drag.connect_drag_update(glib::clone!(
        #[weak]
        zoom,
        move |_, dx, dy| {
            let (x, y) = start.get();
            zoom.viewport.hadjustment().set_value(x - dx);
            zoom.viewport.vadjustment().set_value(y - dy);
        }
    ));
    stage.add_controller(drag);
    let pinch = gtk::GestureZoom::new();
    let initial = Rc::new(Cell::new(1.));
    pinch.connect_begin(glib::clone!(
        #[weak]
        zoom,
        #[strong]
        initial,
        move |_, _| initial.set(zoom.factor.get())
    ));
    pinch.connect_scale_changed(glib::clone!(
        #[weak]
        zoom,
        move |_, s| zoom.resize(initial.get() * s)
    ));
    stage.add_controller(pinch);
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(move |_, key, _, state| {
        if !state.contains(gdk::ModifierType::CONTROL_MASK) {
            return glib::Propagation::Proceed;
        }
        let factor = match key {
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => zoom.factor.get() * 1.5,
            gdk::Key::minus | gdk::Key::KP_Subtract => zoom.factor.get() / 1.5,
            gdk::Key::_0 | gdk::Key::KP_0 => 1.,
            _ => return glib::Propagation::Proceed,
        };
        zoom.resize(factor);
        glib::Propagation::Stop
    });
    panel.add_controller(keys);
}
