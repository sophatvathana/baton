//! macOS menu-bar item (no Dock icon).

use crate::common::{self, Action, Entry};
use baton::clip::HistoryEntry;
use baton::ipc::Status;
use std::collections::HashMap;
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
use tray_icon::menu::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

enum UserEvent {
    Status(Option<Status>, Vec<HistoryEntry>),
    Menu(MenuEvent),
}

fn icon(s: Option<&Status>) -> Option<Icon> {
    let warn = s.map(|s| !s.warnings.is_empty() || !s.pending_pairs.is_empty()).unwrap_or(false);
    let (rgba, w, h) = common::icon_rgba(common::icon_state(s), warn);
    Icon::from_rgba(rgba, w, h).ok()
}

fn append(
    entries: Vec<Entry>,
    add: &mut dyn FnMut(&dyn IsMenuItem),
    actions: &mut HashMap<MenuId, Action>,
) {
    for e in entries {
        match e {
            Entry::Label(l) => add(&MenuItem::new(l, false, None)),
            Entry::Item { label, action, enabled } => {
                let i = MenuItem::new(label, enabled, None);
                actions.insert(i.id().clone(), action);
                add(&i);
            }
            Entry::Check { label, action, checked } | Entry::Radio { label, action, selected: checked } => {
                let i = CheckMenuItem::new(label, true, checked, None);
                actions.insert(i.id().clone(), action);
                add(&i);
            }
            Entry::Sub { label, items } => {
                let sub = Submenu::new(label, true);
                append(items, &mut |x| { let _ = sub.append(x); }, actions);
                add(&sub);
            }
            Entry::Separator => add(&PredefinedMenuItem::separator()),
        }
    }
}

fn build(s: Option<&Status>, h: &[HistoryEntry], actions: &mut HashMap<MenuId, Action>) -> Menu {
    actions.clear();
    let menu = Menu::new();
    append(common::build_menu(s, h), &mut |x| { let _ = menu.append(x); }, actions);
    menu
}

pub fn run() -> anyhow::Result<()> {
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    event_loop.set_activation_policy(ActivationPolicy::Accessory);

    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(UserEvent::Menu(e));
    }));
    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || {
        common::follow(move |s, h| {
            let _ = proxy.send_event(UserEvent::Status(s, h));
        })
    });

    let mut tray: Option<TrayIcon> = None;
    let mut status: Option<Status> = None;
    let mut actions: HashMap<MenuId, Action> = HashMap::new();
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                let menu = build(None, &[], &mut actions);
                tray = TrayIconBuilder::new()
                    .with_menu(Box::new(menu))
                    .with_tooltip("Baton")
                    .with_icon(icon(None).expect("icon"))
                    .build()
                    .ok();
            }
            Event::UserEvent(UserEvent::Status(s, h)) => {
                status = s;
                if let Some(t) = &tray {
                    let menu = build(status.as_ref(), &h, &mut actions);
                    t.set_menu(Some(Box::new(menu)));
                    let _ = t.set_icon(icon(status.as_ref()));
                    let _ = t.set_tooltip(Some(common::tooltip(status.as_ref())));
                }
            }
            Event::UserEvent(UserEvent::Menu(e)) => {
                if let Some(a) = actions.get(&e.id).cloned() {
                    common::run_action(a, status.as_ref());
                }
            }
            _ => {}
        }
    });
}
