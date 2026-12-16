pub fn display_text(text: &str) -> &str {
    if text.is_empty() {
        "[Медиа / вложение]"
    } else {
        text
    }
}

pub fn reply_preview(sender: &str, text: &str) -> String {
    let mut preview = format!("{sender}: ");
    preview.extend(
        text.chars()
            .take(60)
            .map(|c| if c == '\n' { ' ' } else { c }),
    );
    preview
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_empty_text_uses_media_label() {
        assert_eq!(display_text(""), "[Медиа / вложение]");
        assert_eq!(display_text("  "), "  ");
        assert_eq!(display_text("Подпись"), "Подпись");
    }

    #[test]
    fn preview_flattens_lines() {
        assert_eq!(reply_preview("Я", "а\nб"), "Я: а б");
    }

    #[test]
    fn preview_counts_unicode_characters_without_sender() {
        let body = "я🙂".repeat(30);
        assert_eq!(
            reply_preview("Вы", &format!("{body}!")),
            format!("Вы: {body}")
        );
    }
}
