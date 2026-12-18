use super::*;
use crate::model::id::chat;

use crate::model::incoming;

#[test]
fn forward_batches_keep_author_and_album_boundaries() {
    let mut a = incoming(1);
    a.forwarded = Some(crate::model::ForwardAuthor {
        id: Some(chat(8)),
        name: "Автор".into(),
        avatar: None,
    });
    let mut b = a.clone();
    b.timestamp_secs += 1;
    assert!(!avatar_at(&[a.clone(), b.clone()], 0, None));
    assert!(avatar_at(&[a.clone(), b.clone()], 0, Some(1)));
    b.forwarded.as_mut().unwrap().id = Some(chat(9));
    assert!(same_forward_batch(&a, &b));
    assert!(avatar_at(&[a.clone(), b.clone()], 0, None));
    b.timestamp_secs += 3;
    assert!(!same_forward_batch(&a, &b));
    a.album_id = Some(42);
    b.album_id = Some(42);
    assert!(same_forward_batch(&a, &b));
    b.album_id = Some(43);
    assert!(!same_forward_batch(&a, &b));
    b.album_id = Some(42);
    b.sender_id = Some(chat(2));
    assert!(!same_forward_batch(&a, &b));
}

#[test]
fn avatar_ends_each_run_even_with_equal_names() {
    let rows = [incoming(1), incoming(1), incoming(2), incoming(1)];
    let flags: Vec<_> = (0..rows.len()).map(|i| avatar_at(&rows, i, None)).collect();
    assert_eq!(flags, [false, true, true, true]);
    assert!(avatar_at(&rows, 0, Some(1)));
}

#[test]
#[ignore = "Requires a GTK display"]
fn gtk_avatar_layout() {
    adw::init().unwrap();
    super::super::load_app_css();
    let window = adw::ApplicationWindow::builder()
        .default_width(900)
        .default_height(480)
        .build();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let view = ChatView::new(
        window.clone(),
        adw::ToastOverlay::new(),
        tx,
        Rc::new(|| {}),
        Rc::new(|| {}),
        Rc::default(),
        Rc::new(RefCell::new(AppSettings::parse("", None))),
    );
    let layout = super::super::adaptive_chat_layout(&view.widget);
    window.set_content(Some(&layout));
    assert_eq!(
        view.content_stack.visible_child_name().as_deref(),
        Some("empty")
    );
    view.widget.set_show_content(true);
    view.active_peer_id.replace(Some(chat(7)));
    view.content_stack.set_visible_child_name("messages");
    let rows: Vec<_> = (1..=48)
        .map(|id| MessageInfo {
            id,
            text: format!("Тест {id}"),
            ..incoming(7)
        })
        .collect();
    view.current_messages_cache.replace(rows.clone());
    view.populate_messages_list(&rows, false, None);
    let sender_text = |id| {
        let row = view.msg_widgets.borrow()[&id].check_btn.parent().unwrap();
        let content = row.last_child().unwrap();
        let name = content
            .first_child()
            .unwrap()
            .downcast::<gtk::Label>()
            .unwrap();
        if name.get_visible() {
            name.text().to_string()
        } else {
            String::new()
        }
    };
    assert_eq!(sender_text(1).as_str(), rows[0].sender);
    assert!(sender_text(2).is_empty());
    view.populate_messages_list(&rows, false, Some(1));
    assert_eq!(sender_text(2).as_str(), rows[1].sender);
    assert!(sender_text(3).is_empty());
    view.populate_messages_list(&rows, false, None);
    window.present();
    let settle = || {
        let context = glib::MainContext::default();
        context.block_on(glib::timeout_future(Duration::from_millis(120)));
    };
    settle();
    let bounds = |id| {
        view.msg_widgets.borrow()[&id]
            .check_btn
            .parent()
            .unwrap()
            .compute_bounds(&view.messages_container)
            .unwrap()
    };
    assert!((bounds(3).y() - bounds(2).y() - bounds(2).height() - 4.).abs() < 1.);
    assert!(bounds(1).height() > bounds(2).height());
    let adjustment = view.messages_scroll.vadjustment();
    assert!(adjustment.upper() > adjustment.page_size() * 2.);
    view.jump_to_message(48);
    assert!(adjustment.value() > adjustment.page_size());
    view.enter_selection_mode(12);
    view.populate_messages_list(&rows, false, None);
    assert!(view.msg_widgets.borrow()[&12].check_btn.is_active());
    view.exit_selection_mode();
    settle();
    let avatar = view.msg_avatars_map.borrow()[&chat(7)][0].clone();
    assert_eq!(view.msg_avatars_map.borrow()[&chat(7)].len(), 1);
    adjustment.set_value(0.);
    settle();
    let bounds = avatar.compute_bounds(&view.messages_container).unwrap();
    let first = view.msg_widgets.borrow()[&1]
        .check_btn
        .parent()
        .unwrap()
        .compute_bounds(&view.messages_container)
        .unwrap();
    assert_eq!(bounds.width() as i32, MESSAGE_AVATAR_SIZE);
    assert!((bounds.y() - first.y()).abs() < 2.);
    assert!(avatar.custom_image().is_none());
    let button = avatar.parent().unwrap().downcast::<gtk::Button>().unwrap();
    button.emit_clicked();
    assert!(matches!(
        rx.try_recv(),
        Ok(TgCommand::LoadProfile {
            peer_id: Some(id),
            in_sidebar: false
        }) if id==chat(7)
    ));

    // Simulate an asynchronous photo download through the encrypted cache.
    crate::services::privacy::test_key();
    let dir = std::env::temp_dir().join(format!(
        "gg-photo-{}-{}",
        std::process::id(),
        glib::monotonic_time()
    ));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("7_1.jpg");
    let pixel = gtk::gdk::MemoryTexture::new(
        1,
        1,
        gtk::gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_static(&[20, 80, 255, 255]),
        4,
    );
    crate::services::privacy::cache_write(&path, &pixel.save_to_png_bytes()).unwrap();
    view.update_avatar(chat(7), &path, pixel.upcast_ref(), None);
    assert!(avatar.custom_image().is_some());
    view.texture_cache.borrow_mut().reset_root(&dir);
    view.rerender_current_messages();
    settle();
    assert!(
        view.msg_avatars_map.borrow()[&chat(7)][0]
            .custom_image()
            .is_some()
    );
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();

    view.populate_messages_list(&rows, true, Some(12));
    settle();
    assert_eq!(view.msg_avatars_map.borrow()[&chat(7)].len(), 2);
    let mut forwarded = rows[..2].to_vec();
    for msg in &mut forwarded {
        msg.outgoing = true;
        msg.forwarded = Some(crate::model::ForwardAuthor {
            id: Some(chat(19)),
            name: "Автор".into(),
            avatar: None,
        });
    }
    view.populate_messages_list(&forwarded, false, None);
    assert_eq!(view.msg_avatars_map.borrow()[&chat(19)].len(), 1);
    assert!(
        view.messages_box
            .last_child()
            .unwrap()
            .has_css_class("forward-batch")
    );
    view.populate_messages_list(&rows, true, Some(12));
    window.set_default_size(360, 294);
    for _ in 0..10 {
        settle();
        if view.widget.is_collapsed() {
            break;
        }
    }
    assert!(view.widget.is_collapsed());
    let compact_row = view.msg_widgets.borrow()[&2].check_btn.parent().unwrap();
    assert!(compact_row.width() <= view.messages_scroll.width());
    assert_eq!(view.messages_scroll.hadjustment().value(), 0.);
    assert!(view.widget.shows_content());
    view.msg_search_btn.set_active(true);
    view.msg_search_entry.set_text("Тест");
    view.set_search_results(chat(7), "Тест".into(), vec![rows[1].clone()]);
    assert_eq!(
        view.content_stack.visible_child_name().as_deref(),
        Some("search")
    );
    let result = view.search_results_list.row_at_index(0).unwrap();
    assert!(result.is_activatable());
    adw::prelude::ActionRowExt::activate(&result.downcast::<adw::ActionRow>().unwrap());
    assert!(!view.msg_search_btn.is_active());
    view.set_search_results(chat(7), "Тест".into(), vec![rows[1].clone()]);
    assert_eq!(
        view.content_stack.visible_child_name().as_deref(),
        Some("messages")
    );

    let sent: Vec<_> = (1..=2)
        .map(|id| MessageInfo {
            id,
            outgoing: true,
            status: MessageStatus::Sent,
            ..incoming(8)
        })
        .collect();
    view.current_messages_cache.replace(sent.clone());
    view.populate_messages_list(&sent, false, None);
    view.recompute_receipts();
    let reader = ReaderInfo {
        user_id: chat(7).user().unwrap(),
        name: "Аня".into(),
        avatar_path: None,
    };
    let visible = |id| {
        view.msg_widgets.borrow()[&id]
            .readers_btn
            .as_ref()
            .unwrap()
            .get_visible()
    };
    let status = |id| {
        let widgets = view.msg_widgets.borrow();
        let (mark, caption) = widgets[&id].receipt.as_ref().unwrap();
        (mark.text().to_string(), caption.get_visible())
    };
    assert_eq!(status(1), ("✓".into(), false));
    view.on_outbox_read(chat(7), 1, vec![reader.clone()]);
    assert_eq!(status(1), ("✓✓".into(), true));
    assert_eq!(status(2), ("✓".into(), false));
    assert!(visible(1) && !visible(2));
    view.on_outbox_read(chat(7), 2, vec![reader.clone()]);
    assert!(!visible(1) && visible(2));
    assert_eq!(status(1), ("✓✓".into(), false));
    assert_eq!(status(2), ("✓✓".into(), true));
    view.on_message_readers(
        chat(7),
        1,
        false,
        Some(vec![
            reader,
            ReaderInfo {
                user_id: chat(9).user().unwrap(),
                name: "Борис".into(),
                avatar_path: None,
            },
        ]),
    );
    assert!(visible(1) && visible(2));

    // Telegram can confirm a group's read position without naming readers.
    view.current_is_group.replace(true);
    view.current_messages_cache.replace(sent.clone());
    view.populate_messages_list(&sent, true, None);
    view.recompute_receipts();
    view.on_outbox_read(chat(7), 1, Vec::new());
    assert_eq!(status(1), ("✓✓".into(), true));
    assert_eq!(status(2), ("✓".into(), false));
    assert!(!visible(1) && !visible(2));
    let widgets = view.msg_widgets.borrow();
    let (_, caption) = widgets[&1].receipt.as_ref().unwrap();
    assert_eq!(caption.text().as_str(), "Прочитал хотя бы один участник");
    drop(widgets);
    view.widget.set_show_content(false);
    settle();
    assert!(!view.widget.shows_content());
    window.destroy();
    let weak = Rc::downgrade(&view);
    drop(view);
    assert!(
        weak.upgrade().is_none(),
        "widget callbacks retained ChatView"
    );
}

#[test]
fn direction_and_long_pause_break_a_run() {
    let first = incoming(7);
    let mut next = first.clone();
    next.outgoing = true;
    assert!(!continues_sender_run(&first, &next));
    next.outgoing = false;
    next.timestamp_secs += AVATAR_GROUP_GAP_SECS + 1;
    assert!(!continues_sender_run(&first, &next));
}
