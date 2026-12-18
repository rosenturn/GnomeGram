use super::*;
impl ChatView {
    pub(super) fn attach_context_menu_gesture(
        self: &Rc<Self>,
        target: &impl IsA<gtk::Widget>,
        msg: &MessageInfo,
    ) {
        let right_click = gtk::GestureClick::builder()
            .button(3)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let weak = Rc::downgrade(self);
        let id = msg.id;
        let open = move |parent: gtk::Widget, x, y| {
            if let Some(view) = weak.upgrade() {
                view.open_message_menu(&parent, x, y, id);
            }
        };
        let touch_open = open.clone();
        let press = gtk::GestureLongPress::builder()
            .touch_only(true)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        press.connect_pressed(move |gesture, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if let Some(widget) = gesture.widget() {
                touch_open(widget, x, y);
            }
        });
        target.add_controller(press);
        right_click.connect_pressed(move |gesture, _, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if let Some(widget) = gesture.widget() {
                open(widget, x, y);
            }
        });
        target.add_controller(right_click);
    }

    pub(super) fn open_message_menu(
        self: &Rc<Self>,
        parent: &gtk::Widget,
        x: f64,
        y: f64,
        id: i32,
    ) {
        if *self.selection_mode.borrow() {
            return;
        }
        if let Some(msg) = self
            .current_messages_cache
            .borrow()
            .iter()
            .find(|m| m.id == id)
        {
            self.show_message_context_menu(parent, x, y, id, &msg.sender, msg.preview());
        }
    }

    pub(super) fn message_menu_button(self: &Rc<Self>, id: i32) -> gtk::Button {
        let button = gtk::Button::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text("Действия с сообщением")
            .css_classes(["flat", "circular", "message-actions"])
            .valign(gtk::Align::Center)
            .build();
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |btn| {
            if let Some(view) = weak.upgrade() {
                view.open_message_menu(
                    btn.upcast_ref(),
                    f64::from(btn.width()) / 2.,
                    f64::from(btn.height()),
                    id,
                );
            }
        });
        self.selection_bar
            .bind_property("visible", &button, "visible")
            .invert_boolean()
            .sync_create()
            .build();
        button
    }
}
