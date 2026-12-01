//! Configured child-menu navigation and disabled-description alignment.

use super::*;
use crate::bottom_pane::BottomPaneView;
use crate::bottom_pane::ListSelectionView;
use crate::key_hint;
use crate::render::renderable::Renderable;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tokio::sync::mpsc::unbounded_channel;

fn child_menus(runtime: &RuntimeKeymap) -> [(&'static str, SelectionViewParams); 3] {
    let config = TuiKeymap::default();
    let conflicting = keymap_with_replacement(&config, "composer", "submit", "tab")
        .expect("valid key specification");
    let error = RuntimeKeymap::from_config(&conflicting).expect_err("tab already queues a message");
    [
        (
            "action",
            build_keymap_action_menu_params(
                "global".to_string(),
                "open_transcript".to_string(),
                runtime,
                &config,
            ),
        ),
        (
            "replace",
            build_keymap_replace_binding_menu_params(
                "global".to_string(),
                "open_transcript".to_string(),
                runtime,
            ),
        ),
        (
            "conflict",
            build_keymap_conflict_params(
                "composer".to_string(),
                "submit".to_string(),
                "tab".to_string(),
                KeymapEditIntent::ReplaceAll,
                error,
                runtime,
            ),
        ),
    ]
}

/// Reads one buffer row as rendered text, skipping the continuation cells after wide glyphs.
fn buffer_row_text(buf: &Buffer, y: u16) -> String {
    let mut row = String::new();
    let mut x = buf.area.x;
    while x < buf.area.right() {
        let symbol = buf[(x, y)].symbol();
        row.push_str(symbol);
        x += u16::try_from(crate::width::display_width(symbol).max(1)).unwrap_or(1);
    }
    row
}

fn render_menu(view: &ListSelectionView) -> Vec<String> {
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 40, /*height*/ 16,
    );
    let mut buf = Buffer::empty(area);
    view.render(area, &mut buf);
    (0..area.height)
        .map(|y| buffer_row_text(&buf, y).trim_end().to_owned())
        .collect()
}

#[test]
fn child_menu_hints_and_actions_follow_configured_list_bindings() {
    let mut runtime = RuntimeKeymap::defaults();
    runtime.list.accept = vec![key_hint::plain(KeyCode::F(/*n*/ 3))];
    runtime.list.cancel = vec![key_hint::plain(KeyCode::F(/*n*/ 2))];
    for (_, params) in child_menus(&runtime) {
        let (tx, mut rx) = unbounded_channel();
        let mut view =
            ListSelectionView::new(params, AppEventSender::new(tx), runtime.list.clone());
        let rows = render_menu(&view);
        assert_eq!(rows.last().unwrap().trim(), "f3 选择 · f2 返回");
        view.handle_key_event(KeyEvent::from(KeyCode::Enter));
        assert!(rx.try_recv().is_err());
        view.handle_key_event(KeyEvent::from(KeyCode::F(/*n*/ 3)));
        assert!(matches!(
            rx.try_recv(),
            Ok(AppEvent::OpenKeymapCapture {
                capture_mode: KeymapCaptureMode::SingleKey,
                ..
            })
        ));
    }

    for (_, params) in child_menus(&runtime) {
        let (tx, mut rx) = unbounded_channel();
        let mut view =
            ListSelectionView::new(params, AppEventSender::new(tx), runtime.list.clone());
        view.handle_key_event(KeyEvent::from(KeyCode::F(/*n*/ 2)));
        assert!(view.is_complete());
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn disabled_reason_wraps_in_the_description_column() {
    let runtime = RuntimeKeymap::defaults();
    let params = build_keymap_action_menu_params(
        "global".to_string(),
        "open_transcript".to_string(),
        &runtime,
        &TuiKeymap::default(),
    );
    let (tx, _rx) = unbounded_channel();
    let view = ListSelectionView::new(params, AppEventSender::new(tx), runtime.list);
    // Narrow enough that the Chinese disabled reason wraps inside the description column.
    let width = 54;
    let area = Rect::new(
        /*x*/ 0,
        /*y*/ 0,
        width,
        view.desired_height(width),
    );
    let mut buf = Buffer::empty(area);
    view.render(area, &mut buf);
    let rows = (0..area.height)
        .map(|y| buffer_row_text(&buf, y))
        .collect::<Vec<_>>();
    let y = rows
        .iter()
        .position(|row| row.contains("移除自定义绑定 (已禁用)"))
        .expect("disabled action stays visible");
    let reason_start = rows[y]
        .find("没有可移除")
        .unwrap_or_else(|| panic!("reason missing: {rows:#?}"));
    assert!(!rows[y].contains("没有可移除的自定义根级覆盖"), "{rows:#?}");
    let continuation_start = rows[y + 1]
        .find(|ch: char| !ch.is_whitespace())
        .unwrap_or_else(|| panic!("continuation missing: {rows:#?}"));
    assert_eq!(
        crate::width::display_width(&rows[y + 1][..continuation_start]),
        crate::width::display_width(&rows[y][..reason_start])
    );
}
