//! What goes from one client to another: drags, the clipboard and the
//! primary selection.

use std::os::fd::AsFd;

use protocols::cursor_shape_v1::wp_cursor_shape_device_v1::Shape;
use protocols::ext_data_control_v1::client::{
    Event as ControlEvent, ExtDataControlManagerV1, ExtDataControlOfferV1,
    ext_data_control_device_v1 as control_device, ext_data_control_offer_v1 as control_offer,
    ext_data_control_source_v1 as control_source,
};
use protocols::ext_data_control_v1::ext_data_control_device_v1;
use protocols::primary_selection_v1::client::{
    Event as PrimaryEvent, ZwpPrimarySelectionDeviceManagerV1, ZwpPrimarySelectionOfferV1,
    zwp_primary_selection_device_v1 as primary_device,
    zwp_primary_selection_offer_v1 as primary_offer,
    zwp_primary_selection_source_v1 as primary_source,
};
use protocols::wayland::client::{
    Event as WaylandEvent, WlCompositor, WlDataDevice, WlDataDeviceManager, WlDataOffer,
    WlDataSource, WlSeat, wl_data_device, wl_data_offer, wl_data_source, wl_pointer,
};
use protocols::wayland::wl_data_device_manager::DndAction;
use rustix::fs::{MemfdFlags, memfd_create};

use oriel::geometry::Rect;
use oriel::input::{BUTTON_LEFT, Cursor, Grab};

use crate::harness::*;

const URI_LIST: &str = "text/uri-list";

/// What a drag looks like to the client, in words: the events on its data
/// devices, sources and offers, and the pointer coming and going. Offers
/// are collected as they are introduced.
fn drag_events(events: Vec<Event>, offers: &mut Vec<WlDataOffer>) -> Vec<String> {
    let mut log = Vec::new();
    for event in events {
        let Event::Wayland(event) = event else {
            continue;
        };
        match event {
            WaylandEvent::WlDataDevice(_, event) => match event {
                wl_data_device::Event::DataOffer { id } => offers.push(id),
                wl_data_device::Event::Enter { x, y, id, .. } => {
                    let offered = if id.is_some() { "with" } else { "without" };
                    log.push(format!(
                        "enter {},{} {offered} offer",
                        x.to_int(),
                        y.to_int()
                    ));
                }
                wl_data_device::Event::Motion { x, y, .. } => {
                    log.push(format!("motion {},{}", x.to_int(), y.to_int()));
                }
                wl_data_device::Event::Leave => log.push("leave".to_string()),
                wl_data_device::Event::Drop => log.push("drop".to_string()),
                wl_data_device::Event::Selection { .. } => {}
            },
            WaylandEvent::WlDataSource(_, event) => log.push(match event {
                wl_data_source::Event::Target { mime_type } => {
                    format!("target {}", mime_type.as_deref().unwrap_or("none"))
                }
                wl_data_source::Event::Send { mime_type, .. } => format!("send {mime_type}"),
                wl_data_source::Event::Cancelled => "cancelled".to_string(),
                wl_data_source::Event::DndDropPerformed => "drop performed".to_string(),
                wl_data_source::Event::DndFinished => "finished".to_string(),
                wl_data_source::Event::Action { dnd_action } => {
                    format!("source action {}", dnd_action.raw())
                }
            }),
            WaylandEvent::WlDataOffer(_, event) => log.push(match event {
                wl_data_offer::Event::Offer { mime_type } => format!("offers {mime_type}"),
                wl_data_offer::Event::SourceActions { source_actions } => {
                    format!("source allows {}", source_actions.raw())
                }
                wl_data_offer::Event::Action { dnd_action } => {
                    format!("offer action {}", dnd_action.raw())
                }
            }),
            WaylandEvent::WlPointer(_, wl_pointer::Event::Enter { .. }) => {
                log.push("pointer enter".to_string());
            }
            WaylandEvent::WlPointer(_, wl_pointer::Event::Leave { .. }) => {
                log.push("pointer leave".to_string());
            }
            _ => {}
        }
    }
    log
}

/// A client with two windows, the pointer over the front one, and a source
/// that offers a list of files to copy or move.
fn drag_session() -> (Session, WlDataDevice, WlDataSource, Window, Window) {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer = seat.get_pointer();
    let manager: WlDataDeviceManager = session.bind(3);
    let device = manager.get_data_device(&seat);
    let back = session.open_window(400, 300); // at 0, 0
    let front = session.open_window(400, 300); // 32 further each way
    let source = manager.create_data_source();
    source.offer(URI_LIST);
    source.set_actions(DndAction::COPY | DndAction::MOVE);
    session.state.pointer_motion(0, 232.0, 132.0);
    session.pump();
    (session, device, source, back, front)
}

#[test]
fn a_drag_is_offered_to_what_is_under_the_pointer_and_dropped_where_it_is_taken() {
    let (mut session, device, source, _back, front) = drag_session();
    let mut offers = Vec::new();
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.pump();
    device.start_drag(Some(&source), &front.surface, None, 0);
    let events = drag_events(session.pump(), &mut offers);
    assert_eq!(session.state.grab(), Grab::Drag);
    assert_eq!(
        events,
        [
            "pointer leave",
            "offers text/uri-list",
            "source allows 3",
            "enter 200,100 with offer"
        ]
    );
    // The cursor says what letting go would do: so far, nothing.
    assert!(session.state.cursor() == Cursor::Shape(Shape::NoDrop));

    // The target says what it takes; both sides hear what was agreed.
    offers[0].accept(0, Some(URI_LIST));
    offers[0].set_actions(DndAction::COPY | DndAction::MOVE, DndAction::MOVE);
    let events = drag_events(session.pump(), &mut offers);
    assert_eq!(
        events,
        ["target text/uri-list", "source action 2", "offer action 2"]
    );
    assert!(session.state.cursor() == Cursor::Shape(Shape::Move));

    session.state.pointer_motion(0, 240.0, 132.0);
    let events = drag_events(session.pump(), &mut offers);
    assert_eq!(events, ["motion 208,100"]);

    // On to the other window: what was agreed with the first is off.
    session.state.pointer_motion(0, 10.0, 20.0);
    let events = drag_events(session.pump(), &mut offers);
    assert_eq!(
        events,
        [
            "target none",
            "source action 0",
            "leave",
            "offers text/uri-list",
            "source allows 3",
            "enter 10,20 with offer"
        ]
    );
    offers[1].accept(0, Some(URI_LIST));
    offers[1].set_actions(DndAction::COPY, DndAction::COPY);
    let events = drag_events(session.pump(), &mut offers);
    assert_eq!(
        events,
        ["target text/uri-list", "source action 1", "offer action 1"]
    );
    assert!(session.state.cursor() == Cursor::Shape(Shape::Copy));

    session.state.pointer_button(0, BUTTON_LEFT, false);
    let events = drag_events(session.pump(), &mut offers);
    assert_eq!(session.state.grab(), Grab::None);
    assert!(session.state.cursor() == Cursor::Default);
    assert_eq!(events, ["drop", "drop performed", "leave", "pointer enter"]);

    // The data goes from the source to the target after the drop.
    let fd = memfd_create("dropped", MemfdFlags::CLOEXEC).unwrap();
    offers[1].receive(URI_LIST, fd.as_fd());
    offers[1].finish();
    let events = drag_events(session.pump(), &mut offers);
    assert_eq!(events, ["send text/uri-list", "finished"]);
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn a_drag_let_go_where_nothing_takes_it_is_cancelled() {
    let (mut session, device, source, _back, front) = drag_session();
    let mut offers = Vec::new();
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.pump();
    device.start_drag(Some(&source), &front.surface, None, 0);
    session.pump();

    // Over a window that never accepts.
    session.state.pointer_button(0, BUTTON_LEFT, false);
    let events = drag_events(session.pump(), &mut offers);
    assert_eq!(events, ["cancelled", "leave", "pointer enter"]);
    assert_eq!(session.state.grab(), Grab::None);
}

#[test]
fn a_drag_needs_a_button_held_on_the_client() {
    let (mut session, device, source, _back, front) = drag_session();
    let mut offers = Vec::new();
    device.start_drag(Some(&source), &front.surface, None, 0);
    let events = drag_events(session.pump(), &mut offers);
    assert_eq!(events, ["cancelled"]);
    assert_eq!(session.state.grab(), Grab::None);
}

#[test]
fn the_icon_of_a_drag_follows_the_pointer_and_goes_with_the_drag() {
    let (mut session, device, source, _back, front) = drag_session();
    let compositor: WlCompositor = session.bind(6);
    let icon = compositor.create_surface();
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.pump();
    device.start_drag(Some(&source), &front.surface, Some(&icon), 0);
    icon.offset(-8, -4);
    session.draw(&icon, 16, 16);
    session.pump();

    let shown = |session: &Session| {
        let (elements, _) = session.state.scene();
        let icon = elements.iter().find(|element| element.rect.w == 16);
        icon.map(|element| element.rect)
    };
    let top = 132;
    assert_eq!(shown(&session), Some(Rect::new(224, top - 4, 16, 16)));
    session.state.pointer_motion(0, 300.0, f64::from(top));
    assert_eq!(shown(&session), Some(Rect::new(292, top - 4, 16, 16)));
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(shown(&session), None);
}

/// What a client heard of the clipboard and the primary selection, by
/// whichever protocol, with the offers it was introduced to.
#[derive(Default)]
struct Pasted {
    log: Vec<String>,
    data: Vec<WlDataOffer>,
    primary: Vec<ZwpPrimarySelectionOfferV1>,
    control: Vec<ExtDataControlOfferV1>,
}

impl Pasted {
    /// What there is to say of some events, which is forgotten with the
    /// next.
    fn hear(&mut self, events: Vec<Event>) -> &[String] {
        let held = |offer: bool| if offer { "an offer" } else { "nothing" };
        self.log.clear();
        for event in events {
            let said = match event {
                Event::Wayland(WaylandEvent::WlDataDevice(_, event)) => match event {
                    wl_data_device::Event::DataOffer { id } => {
                        self.data.push(id);
                        continue;
                    }
                    wl_data_device::Event::Selection { id } => {
                        format!("clipboard: {}", held(id.is_some()))
                    }
                    _ => continue,
                },
                Event::Wayland(WaylandEvent::WlDataOffer(
                    _,
                    wl_data_offer::Event::Offer { mime_type },
                )) => format!("clipboard offers {mime_type}"),
                Event::Wayland(WaylandEvent::WlDataSource(_, event)) => match event {
                    wl_data_source::Event::Send { mime_type, .. } => {
                        format!("source sends {mime_type}")
                    }
                    wl_data_source::Event::Cancelled => "source cancelled".to_string(),
                    _ => continue,
                },
                Event::Primary(PrimaryEvent::ZwpPrimarySelectionDeviceV1(_, event)) => {
                    match event {
                        primary_device::Event::DataOffer { offer } => {
                            self.primary.push(offer);
                            continue;
                        }
                        primary_device::Event::Selection { id } => {
                            format!("primary: {}", held(id.is_some()))
                        }
                    }
                }
                Event::Primary(PrimaryEvent::ZwpPrimarySelectionOfferV1(
                    _,
                    primary_offer::Event::Offer { mime_type },
                )) => format!("primary offers {mime_type}"),
                Event::Primary(PrimaryEvent::ZwpPrimarySelectionSourceV1(_, event)) => {
                    match event {
                        primary_source::Event::Send { mime_type, .. } => {
                            format!("primary source sends {mime_type}")
                        }
                        primary_source::Event::Cancelled => "primary source cancelled".to_string(),
                    }
                }
                Event::Control(ControlEvent::ExtDataControlDeviceV1(_, event)) => match event {
                    control_device::Event::DataOffer { id } => {
                        self.control.push(id);
                        continue;
                    }
                    control_device::Event::Selection { id } => {
                        format!("control clipboard: {}", held(id.is_some()))
                    }
                    control_device::Event::PrimarySelection { id } => {
                        format!("control primary: {}", held(id.is_some()))
                    }
                    control_device::Event::Finished => "control finished".to_string(),
                },
                Event::Control(ControlEvent::ExtDataControlOfferV1(
                    _,
                    control_offer::Event::Offer { mime_type },
                )) => format!("control offers {mime_type}"),
                Event::Control(ControlEvent::ExtDataControlSourceV1(_, event)) => match event {
                    control_source::Event::Send { mime_type, .. } => {
                        format!("control source sends {mime_type}")
                    }
                    control_source::Event::Cancelled => "control source cancelled".to_string(),
                },
                _ => continue,
            };
            self.log.push(said);
        }
        &self.log
    }
}

const TEXT: &str = "text/plain";

#[test]
fn what_was_selected_last_is_offered_to_the_client_that_has_the_keyboard() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let manager: ZwpPrimarySelectionDeviceManagerV1 = session.bind(1);
    let _window = session.open_window(400, 300);
    let mut heard = Pasted::default();

    // It has the keyboard already, and hears at once that there is nothing.
    let device = manager.get_device(&seat);
    assert_eq!(heard.hear(session.pump()), ["primary: nothing"]);

    let source = manager.create_source();
    source.offer(TEXT);
    device.set_selection(Some(&source), 0);
    assert_eq!(
        heard.hear(session.pump()),
        ["primary offers text/plain", "primary: an offer"]
    );
    let fd = memfd_create("pasted", MemfdFlags::CLOEXEC).unwrap();
    heard.primary[0].receive(TEXT, fd.as_fd());
    assert_eq!(
        heard.hear(session.pump()),
        ["primary source sends text/plain"]
    );

    // Something else is selected: the first source hears that it is over.
    let second = manager.create_source();
    second.offer("text/html");
    device.set_selection(Some(&second), 0);
    assert_eq!(
        heard.hear(session.pump()),
        [
            "primary source cancelled",
            "primary offers text/html",
            "primary: an offer"
        ]
    );
    // What is asked of the first offer still goes nowhere else.
    heard.primary[0].receive(TEXT, fd.as_fd());
    assert_eq!(
        heard.hear(session.pump()),
        ["primary source sends text/plain"]
    );

    // With its source, the selection is gone.
    second.destroy();
    assert_eq!(heard.hear(session.pump()), ["primary: nothing"]);
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn a_clipboard_manager_is_told_what_there_is_to_paste_and_sets_it_itself() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let clipboard: WlDataDeviceManager = session.bind(3);
    let device = clipboard.get_data_device(&seat);
    let _window = session.open_window(400, 300);
    let copied = clipboard.create_data_source();
    copied.offer(TEXT);
    device.set_selection(Some(&copied), 0);
    let mut heard = Pasted::default();
    assert_eq!(
        heard.hear(session.pump()),
        ["clipboard offers text/plain", "clipboard: an offer"]
    );

    // It hears of both when it starts to listen, and reads what it likes.
    let control: ExtDataControlManagerV1 = session.bind(1);
    let manager = control.get_data_device(&seat);
    assert_eq!(
        heard.hear(session.pump()),
        [
            "control offers text/plain",
            "control clipboard: an offer",
            "control primary: nothing"
        ]
    );
    let fd = memfd_create("kept", MemfdFlags::CLOEXEC).unwrap();
    heard.control[0].receive(TEXT, fd.as_fd());
    assert_eq!(heard.hear(session.pump()), ["source sends text/plain"]);

    // It puts something of its own in the clipboard: the client that has
    // the keyboard is offered that, and so is the manager itself.
    let kept = control.create_data_source();
    kept.offer(TEXT);
    kept.offer("text/html");
    manager.set_selection(Some(&kept));
    assert_eq!(
        heard.hear(session.pump()),
        [
            "source cancelled",
            "clipboard offers text/plain",
            "clipboard offers text/html",
            "clipboard: an offer",
            "control offers text/plain",
            "control offers text/html",
            "control clipboard: an offer"
        ]
    );
    heard.data[1].receive("text/html", fd.as_fd());
    assert_eq!(
        heard.hear(session.pump()),
        ["control source sends text/html"]
    );

    // A source is set once.
    manager.set_primary_selection(Some(&kept));
    session.pump();
    let expected = (
        manager.id(),
        ext_data_control_device_v1::Error::UsedSource.raw(),
    );
    assert_eq!(session.protocol_error(), Some(expected));
}
