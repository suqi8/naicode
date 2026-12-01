use super::*;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::BottomPaneView;
use crate::bottom_pane::ListSelectionView;
use crate::keymap::RuntimeKeymap;
use crate::render::renderable::Renderable;
use crossterm::event::KeyCode;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::mpsc::unbounded_channel;

fn routing_popup(view: &RelayRoutingView) -> (ListSelectionView, UnboundedReceiver<AppEvent>) {
    let (tx, rx) = unbounded_channel();
    let popup = ListSelectionView::new(
        relay_routing_popup_params(view),
        AppEventSender::new(tx),
        RuntimeKeymap::defaults().list,
    );
    (popup, rx)
}

fn render_routing_popup(view: &RelayRoutingView) -> String {
    let (popup, _rx) = routing_popup(view);
    let width = 80;
    let height = popup.desired_height(width);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal
        .draw(|frame| popup.render(frame.area(), frame.buffer_mut()))
        .expect("draw relay routing popup");
    format!("{}", terminal.backend())
}

fn auto_available_routing() -> RelayRouting {
    RelayRouting {
        auto: true,
        available: true,
        group: "default".to_string(),
        auto_groups: vec!["cheap".to_string(), "vip".to_string()],
    }
}

fn auto_unavailable_routing() -> RelayRouting {
    RelayRouting {
        auto: false,
        available: false,
        group: "default".to_string(),
        auto_groups: Vec::new(),
    }
}

#[test]
fn relay_routing_popup_auto_available_snapshot() {
    insta::assert_snapshot!(
        "relay_routing_popup_auto_available",
        render_routing_popup(&RelayRoutingView::Ready(auto_available_routing()))
    );
}

#[test]
fn relay_routing_popup_auto_unavailable_snapshot() {
    insta::assert_snapshot!(
        "relay_routing_popup_auto_unavailable",
        render_routing_popup(&RelayRoutingView::Ready(auto_unavailable_routing()))
    );
}

#[test]
fn relay_routing_toggle_sends_routing_update() {
    let current = auto_available_routing();
    let (mut popup, mut rx) = routing_popup(&RelayRoutingView::Ready(current.clone()));

    popup.handle_key_event(KeyCode::Enter.into());

    match rx.try_recv().expect("routing update event") {
        AppEvent::UpdateRelayRouting {
            update,
            current: sent_current,
        } => {
            assert_eq!(
                (update, sent_current),
                (
                    RoutingUpdate {
                        auto: false,
                        group: None,
                    },
                    current,
                )
            );
        }
        event => panic!("unexpected event: {event:?}"),
    }
}

#[test]
fn relay_routing_toggle_is_disabled_when_auto_unavailable() {
    let (mut popup, mut rx) = routing_popup(&RelayRoutingView::Ready(auto_unavailable_routing()));

    popup.handle_key_event(KeyCode::Enter.into());

    match rx.try_recv().expect("model picker event") {
        AppEvent::OpenRelayModelPicker => {}
        event => panic!("unexpected event: {event:?}"),
    }
}
