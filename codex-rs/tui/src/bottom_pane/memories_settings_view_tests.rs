//! Verify that memory settings reserve enough space for wrapped choices.

use super::*;

#[test]
fn reset_confirmation_keeps_both_choices_at_wrap_boundary() {
    let (app_tx, _app_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut view = MemoriesSettingsView::new(
        /*use_memories*/ true,
        /*generate_memories*/ true,
        AppEventSender::new(app_tx),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    view.open_reset_confirmation();

    let mut snapshots = Vec::new();
    for width in [68, 69, 70, 71, 72] {
        let area = Rect::new(
            /*x*/ 0,
            /*y*/ 0,
            width,
            view.desired_height(width),
        );
        let mut buffer = Buffer::empty(area);
        view.render(area, &mut buffer);
        let text = buffer
            .content
            .chunks(usize::from(width))
            .map(|row| {
                crate::test_cell_text::cells_text(row)
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.lines().any(|line| {
                let name = line.trim_start().trim_start_matches('›').trim_start();
                name.starts_with("返回") && !name.starts_with("返回记忆设置")
            }),
            "missing cancel choice at width {width}"
        );
        snapshots.push(format!("width={width}\n{text}"));
    }
    insta::assert_snapshot!(snapshots.join("\n\n"));
}
